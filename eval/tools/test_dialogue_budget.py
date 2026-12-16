"""Checks for the cumulative report and the reference layout. No network."""
import json
import unittest
import dialogue_agent_cache as cache
import dialogue_cache_pair as pair
import dialogue_cache_report as cache_report
import dialogue_deadline as deadline
import dialogue_envelope as envelope
import dialogue_format_trial as formatting
import dialogue_matrix as matrix
import dialogue_parity as parity
import dialogue_sequence as sequence
from dialogue_budget import budget, change, totals, pooled_layout, paired_growth
from dialogue_layout import compact, selection
from dialogue_roster import roster, ROWS
from dialogue_roster_live import audit
from dialogue_paired import COUNTS


class Budget(unittest.TestCase):
    def test_deadline_control_changes_only_the_requested_output_budget(self):
        from unittest.mock import patch
        path = '/v1/chat/completions'
        body = dict(messages=[], max_tokens=96)
        with patch.object(pair.UncachedProvider, '__init__', return_value=None), patch.object(
                pair.UncachedProvider, 'request') as request:
            for n in (96, 384):
                client = deadline.DeadlineProvider(n)
                client.request('/slots')
                request.assert_called_with('/slots', None)
                client.request(path, body)
                request.assert_called_with(path, dict(messages=[], max_tokens=n))
                self.assertEqual(body['max_tokens'], 96)

    def test_deadlines_cover_both_boundaries_and_use_replacement_delays(self):
        from datetime import datetime, timedelta
        checks = set()
        for case in deadline.CASES:
            name, other, start, old, new, limit, inclusive, expected = case
            history, questions, answer = deadline.fixture(case)
            self.assertEqual(len(history), 6)
            self.assertEqual(set(questions), {'ru', 'en'})
            self.assertTrue(all(name in q and other not in q for q in questions.values()))
            self.assertNotEqual(old, new)
            actual = datetime.strptime(start, '%H:%M') + timedelta(minutes=new)
            offset = int((actual - datetime.strptime(limit, '%H:%M')).total_seconds() / 60)
            checks.add((offset, inclusive))
            allowed = offset <= 0 if inclusive else offset < 0
            self.assertEqual(answer, expected)
            self.assertEqual(answer, actual.strftime('%H:%M') + ('|YES' if allowed else '|NO'))
        self.assertEqual(checks, {(i, b) for i in [-1, 0, 1] for b in [True, False]})

    def test_parity_checks_exact_rows_and_keeps_retries_separate(self):
        story = [('Title\nID 12\nID 123', 'ok'), ('Current?', '12')]
        block = dict(kind='step', source='step:1', text='U: Title\nID 12\n[…]')
        body = dict(instructions=cache.POLICY, tools=[], query=story[1][0], evidence=[block])

        def verify(overflow=False, **fields):
            return parity.describe(envelope.encode(dict(body, **fields)), overflow, story, 1, [0], {0: 1})

        regular, retry = verify(), verify(True)
        self.assertEqual(regular['request_bytes'], retry['diagnostic_bytes'])
        self.assertIsNone(retry['request_bytes'])
        self.assertEqual(regular['table_lines'], {'0': 3})
        initial = {('example', 1): retry}
        self.assertFalse(parity.compare(initial, initial)['changes'])
        result = parity.compare(initial, {('example', 1): regular})
        self.assertEqual(len(result['changes']), 1)
        self.assertFalse(result['after']['overflow'])
        self.assertNotIn('Title', json.dumps(result))
        with self.assertRaises(AssertionError):
            parity.compare(initial, {})
        for bad in [[], [block, block], [dict(block, text='U: Title\nID 123')],
                    [dict(block, text='U: ID 12')], [dict(block, source='step:2')]]:
            with self.assertRaises(AssertionError):
                verify(evidence=bad)
        with self.assertRaises(AssertionError):
            verify(tools=['write'])

    def test_fixed_schema_survives_empty_and_permission_change(self):
        body = dict(instructions=cache.POLICY, evidence=[], query='Что?', tools=[])
        self.assertIsNone(envelope.fixed(None))
        for tools in ([], [dict(name='read')], []):
            body['tools'] = tools
            raw = envelope.encode(body)
            table = envelope.fixed(raw)
            self.assertEqual(json.loads(table)['evidence'], dict(columns=list(envelope.COLUMNS), rows=[]))
            self.assertEqual(envelope.expand(table), raw)
            if tools:
                with self.assertRaises(AssertionError):
                    cache.prepare(raw, 'columns', [])
        row = dict(kind='step', source='step:1', rev=2, text='А')
        body['evidence'] = [row]
        raw = envelope.encode(body)
        self.assertEqual(envelope.expand(envelope.fixed(raw)), raw)
        history = [dict(row, text='АБВ')]
        for mode, expected in [('full', history), ('clean', [row]), ('columns', json.loads(envelope.fixed(raw))['evidence'])]:
            self.assertEqual(cache.prepare(raw, mode, history), dict(evidence=expected, query='Что?', tools=[]))
        for invalid in [None, dict(body, instructions='other')]:
            with self.assertRaises(AssertionError):
                cache.prepare(envelope.encode(invalid) if invalid else None, 'full', [])
        for bad in [dict(row, extra='unknown'), dict(text='A'), None]:
            with self.assertRaises(ValueError):
                envelope.fixed(envelope.encode(dict(body, evidence=[bad])))

    def test_setup_excluded_and_missing_counters_unknown(self):
        rows = [dict(turn=i, setup=i == 0, probe=i == 6, stopped=True, exact=i > 1,
                     usage=dict(input=100 if i == 0 else 10, output=1, ms=8, cached=0,
                                fresh=100 if i == 0 else 10)) for i in range(7)]
        cache.validate(rows, 'detour4')
        self.assertEqual(cache.total(rows), dict(turns=6, exact=5, probes=1, solved=1,
                         incomplete=0, input=60, output=6, cached=0, fresh=60, ms=48,
                         cache_n=None, prompt_n=None))
        rows[1]['usage'].update(fresh=None, cached=None)
        cache.validate(rows, 'detour4')
        self.assertIsNone(cache.total(rows)['fresh'])
        self.assertIsNone(cache.total(rows)['cached'])
        with self.assertRaises(AssertionError):
            cache.validate(rows[1:], 'detour4')
        rows[1]['usage'].update(fresh=3, cached=8)
        with self.assertRaises(AssertionError):
            cache.validate(rows, 'detour4')

    def samples(self, scenes):
        samples = []
        for order, modes in enumerate((cache.MODES, cache.MODES[::-1])):
            for scene in scenes:
                count, probes, _ = (cache.FIELD_CASES | cache.CASES)[scene]
                for mode in modes:
                    rows = [dict(turn=i, setup=i == 0, probe=i in probes, records=i,
                                 exact=mode != 'clean' or i != probes[0], stopped=True,
                                 usage=dict(input=8, output=1, ms=1, cached=None, fresh=None))
                            for i in range(count+1)]
                    samples.append(dict(scene=scene, order=order, mode=mode, rows=rows))
        return samples

    def test_reference_agent_continuity_requires_all_nine_scenes(self):
        samples = self.samples(cache.CONTINUITY)
        data = cache_report.summarize(samples, cache.CONTINUITY)
        self.assertEqual(len(data['by_order']), 18)
        self.assertEqual(data['totals']['clean']['turns'], 222)
        with self.assertRaises(AssertionError):
            cache_report.summarize(samples, cache.CONTINUITY[:-1])
        with self.assertRaises(AssertionError):
            cache_report.summarize(self.samples(cache.SCENES), cache.CONTINUITY)

    def test_uncached_pair_requires_both_counters_on_every_request(self):
        from unittest.mock import patch
        path = '/v1/chat/completions'
        usage = dict(prompt_tokens=7, completion_tokens=1, total_tokens=8,
                     prompt_tokens_details=dict(cached_tokens=0))
        result = dict(usage=usage, timings=dict(cache_n=0, prompt_n=7))
        client = object.__new__(pair.UncachedProvider)
        with patch.object(cache.choice.Provider, 'request', return_value=result) as request:
            client.request('/slots')
            request.assert_called_once_with('/slots', None)
            body = {'messages': []}
            self.assertIs(client.request(path, body), result)
            request.assert_called_with(path, dict(body, cache_prompt=False))
            self.assertNotIn('cache_prompt', body)
            for bad in [dict(timings={}), dict(timings=dict(cache_n=1, prompt_n=6)),
                        dict(timings=dict(cache_n=0, prompt_n=6)),
                        dict(usage=dict(usage, prompt_tokens_details={})),
                        dict(usage=dict(usage, prompt_tokens_details=dict(cached_tokens=1)))]:
                request.return_value = dict(result, **bad)
                with self.assertRaises(AssertionError):
                    client.request(path, body)

    def test_clean_build_pair_checks_scope_order_and_source_counts(self):
        servers = dict(before='A', after='B')
        change = dict(scene='festival', turn=4, before=dict(sources=[0, 1, 2, 3]),
                      after=dict(sources=[0, 1, 2]))
        data = dict(synthetic=True, setup_included=True, servers=servers, scenes=cache.CONTINUITY,
                    before=dict(overflow=[]), after=dict(overflow=[]), changes=[change])
        selected = pair.selection(data, servers)
        self.assertEqual(selected, {'festival': {4: dict(before=4, after=3)}})
        for bad in [dict(servers=dict(before='B', after='A')), dict(changes=[change, change]),
                    dict(after=dict(overflow=[4])), dict(changes=[])]:
            with self.assertRaises(AssertionError):
                pair.selection(dict(data, **bad), servers)
        both = self.samples(['festival']) + self.samples(['festival'])
        arms = [dict(a, build=b, order=i//2) for i, (a, b) in enumerate(zip(
            [a for a in both if a['mode'] == 'clean'], ('before', 'after', 'after', 'before'), strict=True))]
        for arm in arms:
            if arm['build'] == 'after':
                arm['rows'][4]['records'] = 3
        self.assertEqual(pair.summarize(arms, selected)['totals']['after']['turns'], 32)
        with self.assertRaises(AssertionError):
            pair.summarize(arms[:-1], selected)
        arms[1]['rows'][4]['records'] = 4
        with self.assertRaises(AssertionError):
            pair.summarize(arms, selected)
        arms[1]['rows'][4]['records'] = 3
        arms[1]['rows'][5]['usage']['input'] += 1
        with self.assertRaises(AssertionError):
            pair.summarize(arms, selected)

    def test_live_report_requires_two_orders_and_matches_probe_indices(self):
        samples = self.samples(cache.SCENES)
        samples[0]['rows'][0]['usage'].update(cached=7, fresh=1)
        samples[0]['rows'][1]['usage'].update(cached=2, fresh=6)
        data = cache_report.summarize(samples)
        self.assertEqual(data['by_order'][0]['cache_reads']['full'], [[1, 2]])
        self.assertIsNone(data['order_totals'][0]['full']['cached'])
        self.assertEqual(data['order_totals'][1]['full']['probes'], 25)
        self.assertEqual(data['totals']['full']['solved'] - data['totals']['clean']['solved'], 8)
        self.assertEqual(data['by_order'][1]['columns_vs_clean'], dict(gained=[6], lost=[]))
        for bad in [samples[:-1], samples[::-1], samples + [samples[-1]]]:
            with self.assertRaises(AssertionError):
                cache_report.summarize(bad)
        samples[2]['rows'][-1]['records'] -= 1
        with self.assertRaises(AssertionError):
            cache_report.summarize(samples)

    def test_probe_transitions_are_paired_and_setup_is_excluded(self):
        def arm(missed):
            result = dict.fromkeys(COUNTS, 0)
            result.update(turns=10, exact=10-len(missed), probes=5,
                          solved=5-len(set(missed).intersection(range(6, 11))),
                          fresh_by_turn=[1]*10, missed=missed, input=10, input_fresh=10, total=10)
            return result
        rows = [dict(turn=i, proven=False) for i in range(1, 11)]
        pair = dict(normal=arm([2, 6, 8]), clean=arm([7, 8]), evidence=dict(rows=rows))
        checks = matrix.pair_stats(pair, 'freight', 1)
        self.assertEqual((checks['gained'], checks['lost'], checks['both_wrong']), ([6], [7], [8]))
        self.assertEqual(len(checks['unverified']), 10)
        rows[6] = dict(turn=7, proven=True, unchanged=True, format_from=6, format_bytes=40,
                       sources={'6': []}, neighbors=0, missing=[], extra_sources=[])
        with self.assertRaises(ValueError):
            matrix.pair_stats(pair, 'freight', 1)
        rows.pop()
        with self.assertRaises(ValueError):
            matrix.pair_stats(pair, 'freight', 1)

    def test_format_provenance_separate_from_facts(self):
        story = sequence.fixture('migration')[0]
        meta = formatting.pattern(story[11], story[12][0])
        length = len(meta.encode())
        size = sequence.packet_size(story, {}, shape=meta)
        receipt = (f'context delivery seq=13 evidence=12:1:0:1.0.37.101:8.0.37.101 '
                   f'packed=11~{length} bytes={size}')
        def verify(line):
            return sequence.verify(line, 'migration', dict(turns=15, skipped=['other'], receipts=14))['rows'][11]
        row = verify(receipt)
        self.assertEqual((row['format_from'], row['format_bytes']), (11, length))
        self.assertEqual(list(row['sources']), ['0', '1', '8'])
        self.assertEqual((row['missing'], row['extra_sources'], row['packed']), ([], [], []))
        for invalid in (receipt.replace('11~', '10~'), receipt.replace('~', '~1'),
                        receipt.replace('11~', '11~1,11~'), receipt.replace(' packed', ':11 packed'),
                        receipt.replace('bytes=', 'bytes=1')):
            with self.assertRaises(AssertionError):
                verify(invalid)

    def test_frozen_labels(self):
        story, required, target = sequence.fixture('freight')
        self.assertEqual(story[7][1], '|'.join(story[n][0].splitlines()[target[n]].split()[-1].strip('.')
                                           for n in (4, 1)))
        self.assertEqual((story[8][1], story[9][1]), ('PINE|CEDAR', '2001/2101'))
        self.assertEqual(required[10], [0])
        story, required, target = sequence.fixture('venue')
        self.assertTrue(story[1][0].splitlines()[target[1]].endswith('15:19.'))
        self.assertTrue(story[4][0].splitlines()[target[4]].endswith('11:15.'))
        self.assertEqual((story[8][1], story[10][1]), ('16:00|NO', '15:29|NO'))
        self.assertEqual(required[10], [0, 1, 9])

    def test_isolated_format_control(self):
        trial = formatting.scenario(True)
        original = formatting.scenario(False)
        self.assertEqual(trial[:2], original[:2])
        self.assertEqual(trial[-1], original[-1])
        self.assertIn('number|number|number', trial[2][0])
        for value in ('5032', '5128', '5106'):
            self.assertNotIn(value, trial[2][0])
        old = 'For KG-017. Return only AVERAGE|SUM.'
        new = 'For KG-017. Reply only EAST|WEST.'
        self.assertIsNotNone(formatting.pattern((old, '17|51'), new))
        for bad in ['17', '17|51|90', 'OK|OK', '17|51 plus 90']:
            self.assertIsNone(formatting.pattern((old, bad), new))
        self.assertIsNone(formatting.pattern((old, '17|51'), new.replace('017','018')))

    def test_lossless_optional_transport(self):
        body = dict(instructions='rule', evidence=[
            dict(kind='step', source='step:1', rev=2, text='А, "нет".'),
            dict(kind='step', source='step:2', rev=3, text='Next')],
            query='Что?', tools=[dict(name='read')])
        raw = envelope.encode(body)
        short = envelope.smaller(raw, len)
        self.assertNotEqual(short, raw)
        self.assertEqual(envelope.expand(short), raw)
        self.assertEqual(envelope.smaller(raw, lambda _: 10), raw)
        self.assertIsNone(envelope.smaller(None, len))
        with self.assertRaises(ValueError):
            envelope.smaller(raw, lambda _: -1)
        with self.assertRaises(ValueError):
            envelope.expand(envelope.encode(dict(evidence=dict(columns=envelope.COLUMNS, rows=[[1]]))))
        body['evidence'][0]['extra'] = 1
        raw = envelope.encode(body)
        self.assertEqual(envelope.smaller(raw, len), raw)

    def test_weighted_percent_and_missing_scene(self):
        def case(history, sent, fresh):
            entry = dict(bytes=dict(body=500, history=history, sent=sent, remaining=sent-500+history,
                                    minimum_bytes=500-history),
                         sent_message_parts={}, phases={'return':dict(fresh=fresh)})
            return dict(layout=dict(normal=entry, clean=entry))
        tests = [case(100, 401, 90), case(300, 499, 7)]
        data = pooled_layout(tests)['clean']
        self.assertEqual((data['body_removed_percent'], data['history_removed_percent']), (10, 25))
        self.assertEqual(data['phases']['return']['fresh'], 97)
        self.assertIsNone(pooled_layout(tests + [dict(layout=None)]))
        def arm(n, c):
            return dict(normal=dict(input=n, input_fresh=n), clean=dict(input=c, input_fresh=c))
        self.assertEqual(paired_growth(arm(200, 190), arm(400, 360))['input'], 5.0)

    def test_partition_and_limit(self):
        parts = dict(raw=dict(other=500), sent=dict(other=405), head=200, instructions=10, tools=30)
        data = budget('600,200,30,120,150', parts)
        self.assertEqual((data['body'], data['minimum_bytes'], data['sent'], data['remaining']),
                         (600, 480, 505, 25))
        self.assertEqual(data['framing_and_options'], 60)
        for bad in ['600,200,30,120,149', '530,200,30,120,150', '600,200,30,60,210']:
            with self.assertRaises(AssertionError):
                budget(bad, parts)

    def test_totals_and_missing_denominator(self):
        arm = dict.fromkeys(COUNTS, 0)
        arm.update(input=151, input_fresh=10, cache_read=140, cache_write=1)
        case = dict(pairs=[dict(clean=arm), dict(clean=arm)], total=dict(clean={k:v*2 for k,v in arm.items()}))
        self.assertEqual(totals(case, 'clean')['input'], 302)
        self.assertIsNone(change(arm, arm)['output'])
        case['total']['clean']['input'] -= 1
        with self.assertRaises(AssertionError):
            totals(case, 'clean')

    def test_reference_layout_never_drops_metadata_or_reorders(self):
        body = dict(instructions='p', tools=[], query='q', evidence=[
            dict(kind='step', source=str(n), rev=1, text='text') for n in (2,1)])
        table = compact(body)['evidence']
        self.assertEqual([dict(zip(table['columns'], row, strict=True)) for row in table['rows']], body['evidence'])
        body['evidence'][0]['extra'] = 1
        self.assertIs(compact(body), body)

    def test_untrusted_ids(self):
        candidates = {1:'a', 2:'b'}
        for text in ['[false]', '[1,1]', '[3]', '{}', 'oops', '[1.0]', None]:
            self.assertIsNone(selection(text, candidates))
        self.assertEqual(selection('[2,1]', candidates), [1,2])

    def test_holdout_and_missing_proof(self):
        story = roster()
        self.assertTrue(story[1][0].splitlines()[ROWS[1]].endswith('13:25.'))
        self.assertTrue(story[4][0].splitlines()[ROWS[4]].endswith('18:30.'))
        data = audit('', dict(skipped=['bypass']))
        self.assertEqual(len(data), len(story)-1)
        self.assertFalse(any(r['proven'] for r in data))
