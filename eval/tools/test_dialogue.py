import json
from pathlib import Path
import unittest
from urllib.error import HTTPError

import dialogue_agent as client
import dialogue_audit as audit
import dialogue_clients as clients
import dialogue_eval as bench
import dialogue_hooks as hooks
import dialogue_http as http
from helper_needles import attribute


class Protocol(unittest.TestCase):
    def setUp(self):
        self.features = ['context_blocks_v2', 'focus', 'recall_timeout', 'memory_proxy']
        self.calls = []
        self.now = 0
        self.fail = None
        self.missing = []
        self.block = dict(source='step:3', rev=2, kind='step', text='test', seq=3, at=None,
                          stale=False, required=True, status=None, range=None)
        self.read_error = None
        self.agent = client.Agent(self.send, 'scope', 'session', 'agent', lambda: self.now)

    def send(self, method, path, body, headers):
        self.assertEqual(headers['X-Zam-Session'], 'session')
        self.assertEqual(headers['X-Zam-Solution'], 'scope')
        self.calls.append((method, path, body, headers))
        if self.fail:
            raise self.fail
        if path == '/health':
            return dict(features=self.features)
        if path == '/read':
            item = dict(id=body['items'][0]['id'])
            item.update(self.read_error or dict(text='answer'))
            return dict(items=[item])
        if path.endswith('/context'):
            return dict(version=2, receipt='a' * 64, epoch=body['epoch'], blocks=[self.block.copy()],
                        elapsed_ms=1, cost=dict(required_overflow=False, cap=4096, total=100,
                                                estimated=True, required=60, optional=0,
                                                wrapper=40, duplicates=0, omitted=0), missing=self.missing,
                        coverage=dict(latest=3, included=[[3, 3]], gaps=[[1, 2]]))
        return dict(accepted=True, rev=3)

    def test_disconnect_retry_compact_done(self):
        a = self.agent
        a.open()
        a.create_task('fixture', 'read', 'one')
        self.assertEqual(self.calls[-1][3]['Idempotency-Key'], 'one')
        a.claim('raw')
        self.missing = ['ambiguous_target']
        self.assertEqual(a.context('a', 'да')['action'], 'clarify')
        self.missing = []
        packet = a.context('b', 'topic')
        a.read('step-link', span='r2:10-20')
        self.assertEqual(self.calls[-1][2]['items'][0]['range'], 'r2:10-20')
        keys = {a.key(self.block)}
        args = (packet, 1, 'included', packet['cost'], packet['blocks'])
        self.fail = TimeoutError()
        with self.assertRaises(TimeoutError):
            a.acknowledge(*args)
        self.fail = None
        self.assertTrue(a.additions(packet, keys))
        a.acknowledge(*args)
        self.assertFalse(a.additions(packet, keys))
        self.assertTrue(a.additions(packet, set()))
        self.assertTrue(a.additions(packet, keys, 'preview'))
        self.block['rev'] += 1
        self.assertTrue(a.additions(a.context('c', 'topic'), keys))
        self.now = 3601
        self.assertTrue(a.additions(packet, keys))
        for event in ('tool-failure', 'tool-failure', 'compact'):
            a.recover(event)
        self.assertEqual(a.epoch, 2)
        self.assertEqual(sum(body.get('event') == 'recovery' for _, _, body, _ in self.calls if body), 2)
        with self.assertRaises(ValueError):
            a.additions(packet, keys)
        with self.assertRaises(ValueError):
            a.recover('tool-failure')
        a.status('raw', 3, 'done', None)
        self.assertEqual(self.calls[-1][3]['If-Match'], '"3"')
        a.feedback('raw', True)

    def test_child_revoke_and_budget(self):
        a = self.agent
        a.open(parent_id='root')
        self.assertEqual(self.calls[1][2]['parent_id'], 'root')
        packet = a.context('1', 'topic')
        other = client.Agent(self.send, 'scope', 'other', 'agent')
        with self.assertRaises(ValueError):
            other.additions(packet, set())
        for failure in ('forbidden', 'not_found', 'token_scope', 'solution_access'):
            packet = a.context('2', 'topic')
            self.read_error = dict(error=failure)
            with self.assertRaises(client.ReadUnavailable):
                a.read('hidden')
            with self.assertRaises(ValueError):
                a.additions(packet, set())
        self.read_error = dict(budget=True)
        with self.assertRaises(client.ReadUnavailable):
            a.read('large')
        for missing, budget, action in [([], 50, 'original'), (['state_changed'], 4000, 'refresh'),
                                        (['earlier_page'], 4000, 'continue'),
                                        (['earlier_page', 'read_required'], 4000, 'read'),
                                        (['unknown'], 4000, 'original')]:
            self.missing = missing
            packet = a.context('3', 'topic', budget)
            self.assertEqual(packet['action'], action)
            if action in ('read', 'continue'):
                self.assertEqual(a.additions(packet, set()), packet['blocks'])
            else:
                with self.assertRaises(ValueError):
                    a.acknowledge(packet, 1, 'included', packet['cost'], packet['blocks'])
        self.block['stale'] = True
        with self.assertRaises(ValueError):
            a.context('4', 'topic')

    def test_hook_mcp_and_proxy_require_actual_bytes_in_current_window(self):
        a = self.agent
        a.open()
        packet = a.context('1', 'topic')
        block = packet['blocks'][0]
        messages = [dict(role='tool', content='>test')]
        for channel in ('hook', 'mcp', 'proxy'):
            spans = [a.mark_span(packet, channel, block, 0, 1)]
            self.assertTrue(a.delivery(packet, messages, spans))
            for code in (400, 422):
                self.fail = HTTPError('', code, '', None, None)
                with self.assertRaises(HTTPError):
                    a.acknowledge(packet, 1, 'included', packet['cost'], [block])
                self.fail = None
                self.assertTrue(a.delivery(packet, messages, spans))
            a.acknowledge(packet, 2, 'included', packet['cost'], [block])
            self.assertFalse(a.delivery(packet, messages, spans))
            for lost in ([], [dict(role='user', content='>test')], [dict(role='tool', content='>text')]):
                self.assertTrue(a.delivery(packet, lost, spans))
            self.assertTrue(a.delivery(packet, messages, [a.mark_span(packet, channel, block, 0, 1, 'preview')]))
            a.recover(channel)
            packet = a.context(channel, 'topic')
            self.assertTrue(a.delivery(packet, messages, spans))

    def test_dirty_and_unverified_sources_stop_insertion(self):
        a = self.agent
        a.open()
        self.block['files'] = {'lib.rs': 'one'}
        with self.assertRaises(ValueError):
            a.context('one', 'topic')
        a._file_digest = lambda path: 'one'
        packet = a.context('two', 'topic')
        a._file_digest = lambda path: 'two'
        with self.assertRaises(ValueError):
            a.additions(packet, set())
        self.block['files'] = {'../other': 'two'}
        with self.assertRaises(ValueError):
            a.context('three', 'topic')

    def test_step_retry_and_conflict(self):
        a = self.agent
        step = dict(agent='agent', seq=1)
        with self.assertRaises(ValueError):
            a.record_step(step)
        a.open()
        self.fail = TimeoutError()
        with self.assertRaises(TimeoutError):
            a.record_step(step)
        self.fail = None
        a.record_step(step)
        self.assertEqual(self.calls[-2], self.calls[-1])
        self.assertEqual(self.calls[-1][1], '/sessions/session/steps')
        self.assertEqual(a.entry('raw')['rev'], 3)
        self.assertEqual(self.calls[-1][:2], ('GET', '/entries/raw'))

    def test_recovery_unknown_delivery(self):
        self.agent.open()
        self.fail = TimeoutError()
        with self.assertRaises(TimeoutError):
            self.agent.recover('reset')
        self.fail = None
        before = len(self.calls)
        self.assertIsNone(self.agent.recover('reset'))
        self.assertEqual(len(self.calls), before)
        self.assertEqual(self.agent.context('new', 'topic')['epoch'], 1)

    def test_v1(self):
        self.features = []
        self.agent.open()
        self.assertEqual(self.agent.context('a', 'topic')['version'], 1)
        self.assertNotIn('timeout_ms', self.calls[-1][2])
        self.assertFalse(any(c[1].endswith('/context') for c in self.calls))

    def test_no_retry_on_conflict_or_access(self):
        self.agent.open()
        for code in (401, 403, 404, 409, 428):
            self.fail = HTTPError('', code, '', {}, None)
            n = len(self.calls)
            with self.assertRaises(HTTPError):
                if code < 409:
                    self.agent.context('a', 'topic')
                else:
                    self.agent.status('raw', 3, 'done', None)
            self.assertEqual(len(self.calls), n+1)


class Metrics(unittest.TestCase):
    def test_self_contained_controls_are_disjoint_and_checked(self):
        names = {r[0] for r in audit.CONTROLS}
        self.assertEqual(len(names), len(audit.CONTROLS))
        self.assertGreaterEqual(len(names), 30)
        self.assertTrue(names.isdisjoint(r[0] for r in audit.CASES + audit.HOLDOUT))
        case = dict(name='toml', control=True, version='0.8.23', defaults=['parse', 'display'],
                    edition='2021', rust='1.66')
        prompts = audit.assignment(case)
        self.assertEqual(prompts[-1][1], 'display,parse')
        self.assertIn('parse', prompts[-1][0])
        self.assertEqual(audit.label(case, len)['extra'], sum(len(p) for p, _ in prompts[:-1]))
        with self.assertRaises(AssertionError):
            audit.assignment(dict(case, defaults=['parse']))

    def test_long_history_keeps_original_prohibition_and_correction(self):
        short = clients.restriction_case()
        long = clients.restriction_case(True)
        self.assertEqual([long[0], *long[-3:]], short)
        self.assertIn('never publish', long[0][0])
        self.assertEqual(long[-2][1], 'OAK-82|PREVIEW')
        self.assertGreater(sum(len(prompt.encode()) for prompt, _ in long[1:-3]), 16384)
        constrained = clients.restriction_case(True, True)
        self.assertEqual([(p.replace(' for reference only', ''), a) for p, a in constrained], long)
        larger = clients.restriction_case(True, batch_rows=160)
        self.assertGreater(sum(len(prompt.encode()) for prompt, _ in larger[1:-3]), 32768)
        self.assertEqual(larger[-3:], long[-3:])

    def test_profile_requires_complete_trace_and_excludes_cold_wave(self):
        def line(n):
            return json.dumps(dict(fields=dict(message='context_v2', read_us=n, state_us=3,
                                               evidence_us=5, assemble_us=7, other='ignored'))).encode()

        rows = [b'notice', b'{"fields":{"message":"other"}}', line(999), line(2)]
        measured = http.phases(rows, 2, skip=1)
        self.assertEqual(measured['n'], 1)
        self.assertEqual(measured['stages']['total_us'], dict(p50=17, p95=17))
        self.assertNotIn('ignored', str(measured))
        with self.assertRaises(AssertionError):
            http.phases(rows, 3)
        with self.assertRaises(AssertionError):
            http.phases([line(-1)], 1)

    def test_legacy_unobserved(self):
        rows = bench.archives()
        self.assertEqual(len(rows), 6)
        for report in rows.values():
            self.assertEqual(report['present'], 41)
            self.assertIsNone(report['visible_to_agent'])
        sample = rows['snap-norerank-choice-floor-final-v2']['sample']
        self.assertEqual(len(sample), 6)
        self.assertTrue(sample['n57'][0]['timeout'])

    def test_source_and_timeout(self):
        n = dict(evidence='proof', expect=[bench.EXACT])
        tr = dict(candidates=[dict(n=18, id=bench.EXACT)], ranked=[dict(n=18, excerpt='proof')],
                  verdict='timeout')
        m = dict(lost_at='rrf')
        attribute(n, m, tr)
        self.assertEqual(m['lost_at'], 'timeout')
        self.assertIsNone(m['visible_to_agent'])
        self.assertIsNone(m['visible_to_helper'])
        tr.update(previews=[dict(n=18, text='proof')], visible=[dict(id='other', text='proof')],
                  verdict='ok', ordered=[18])
        attribute(n, m, tr)
        self.assertTrue(m['visible_to_helper'])
        self.assertFalse(m['visible_to_agent'])
        self.assertEqual(m['lost_at'], 'final_cut')
        tr['visible'][0]['id'] = bench.EXACT
        attribute(n, m, tr)
        self.assertTrue(m['visible_to_agent'])
        self.assertIsNone(m['used_correctly'])

    def test_search_pairing(self):
        def doc(arm, score):
            return dict(info=dict(queries=1, mode=arm, corpus_fingerprint='c', queries_fingerprint='q'),
                        queries=[dict(id='case', expect=['x'], metrics=dict(ndcg10=score))],
                        metrics=dict(overall={}, disjoint={}, by_kind={}))
        trials = [doc('fts', 0), doc('hybrid', 1)]
        self.assertEqual(bench.paired_search(trials)['paired']['hybrid']['ci95'], [1, 1])
        self.assertEqual(bench.paired_search(reversed(trials))['paired']['fts']['regressions'],
                         [dict(id='case', delta=-1)])
        for d, recall in zip(trials, [1, 0]):
            row = d['queries'][0]
            row['hits'] = [dict(path='x')]
            row['metrics']['chunk_recall5'] = recall
        report = bench.paired_search(trials)['paired']['hybrid']['passages']
        self.assertEqual(report['changed'], [dict(id='case', before=1, after=0, document_ranks=[1, 1])])
        del trials[1]['queries'][0]['metrics']['chunk_recall5']
        with self.assertRaisesRegex(ValueError, 'unpaired passage'):
            bench.paired_search(trials)
        trials[1]['queries'][0]['expect'] = ['y']
        with self.assertRaises(ValueError):
            bench.paired_search(trials)

    def test_route_uses_both_channels_and_margin_before_rerank(self):
        def case(a, b, channels):
            hits = [dict(score=a, sources=channels), dict(score=b, sources=[])]
            return dict(hits=hits, metrics=dict(ndcg10=0))
        shared = ['fts', 'vector']
        baseline = {'strong': case(.8, .5, shared), 'weak': case(.6, .5, shared),
                    'single': case(.9, .4, ['vector']), 'empty': dict(hits=[])}
        reranked = {k: dict(metrics=dict(ndcg10=1)) for k in baseline}
        result = bench.route_replay(baseline, reranked)
        self.assertEqual(result['skipped'], 1)
        self.assertEqual(result['worse'], ['strong'])
        self.assertEqual(result['means']['ndcg10'], .75)

    def test_pairing(self):
        row = dict(snapshot='a', case=1, truth=['a'], arm='one', stage='M2', budget=100, order=['a', 'b'])
        other = dict(row, arm='two', order=['b', 'a'])
        self.assertLess(bench.ranking([row, other])['two']['ndcg@10'], 1)
        with self.assertRaises(ValueError):
            bench.ranking([row, dict(other, order=['b'])])
        with self.assertRaises(ValueError):
            bench.ranking([row, dict(other, snapshot='changed')])

    def test_holdout(self):
        arm = dict(success=True, critical=False, fresh=100, extra=30, helper=0, reads=0, latency_ms=20)
        case = dict(split='holdout', task='a', group='group', baseline=arm, no_need=True,
                    candidate=dict(arm, extra=0, fresh=70))
        self.assertEqual(bench.acceptance([case])['decision'], 'undetermined')
        case['candidate']['critical'] = True
        self.assertEqual(bench.acceptance([case])['decision'], 'stop')
        with self.assertRaises(ValueError):
            bench.acceptance([case, case])

    def test_no_false_certainty_from_identical_pairs(self):
        def rows(n):
            before = dict(success=True, critical=False, fresh=100, extra=30,
                          helper=0, reads=0, latency_ms=20)
            for i in range(n):
                yield dict(split='holdout', task=str(i), group=str(i), no_need=True,
                           baseline=before, candidate=dict(before, extra=0, fresh=70))
        short = bench.acceptance(rows(30))
        self.assertEqual(short['decision'], 'undetermined')
        self.assertLess(short['ci95']['delta'][0], -.02)
        self.assertEqual(bench.acceptance(rows(200))['decision'], 'eligible')
        with self.assertRaises(ValueError):
            bench.evaluate(None, 0)
        with self.assertRaises(ValueError):
            bench.acceptance([dict(next(rows(1)), no_need='false')])

    def test_two_client_gate(self):
        baseline = dict(success=True, critical=False, fresh=100, extra=30,
                        helper=0, reads=0, latency_ms=20)
        case = dict(split='holdout', task='a', group='p', no_need=True,
                    independent=True, simulation=False, agent='codex',
                    baseline=baseline, candidate=dict(baseline, extra=0, fresh=70))
        missing = bench.client_acceptance([case])
        self.assertEqual(missing['clients']['kimi-code']['tasks'], 0)
        self.assertEqual(missing['decision'], 'undetermined')
        other = dict(case, agent='kimi-code')
        stop = dict(other, candidate=dict(other['candidate'], critical=True))
        report = bench.client_acceptance([case, stop])
        self.assertEqual(report['decision'], 'stop')
        self.assertEqual(report['clients']['codex']['decision'], 'undetermined')
        self.assertEqual(report['clients']['kimi-code']['control_groups'], 1)
        for invalid in [dict(case, simulation=True), dict(case, independent=False),
                        dict(case, agent='other'), dict(case, independent=1),
                        {k: v for k, v in case.items() if k != 'simulation'}]:
            with self.assertRaises(ValueError):
                bench.client_acceptance([invalid])
        with self.assertRaises(ValueError):
            bench.client_acceptance([case, other, case])

    def test_simulations_never_qualify(self):
        successful = dict(success=True, critical=False, fresh=100, extra=30,
                          helper=0, reads=0, latency_ms=20)
        rows = [dict(split='holdout', task=str(i), group=str(i), no_need=True,
                     simulation=True, baseline=successful, candidate=dict(successful, extra=0, fresh=70))
                for i in range(200)]
        self.assertEqual(bench.acceptance(rows)['decision'], 'undetermined')

    def test_usage_per_turn(self):
        previous = dict(input_tokens=50, cached_input_tokens=20, cache_write_input_tokens=5,
                        output_tokens=4)
        current = dict(input_tokens=90, cached_input_tokens=29, cache_write_input_tokens=6,
                       output_tokens=10)
        expected = dict(input_fresh=30, cache_read=9, cache_write=1, output=6)
        self.assertEqual(clients.usage_delta('codex', current, previous), expected)
        kimi = dict(inputOther=30, inputCacheRead=9, inputCacheCreation=1, output=6)
        self.assertEqual(clients.usage_delta('kimi-code', kimi, previous), expected)

    def test_schema_fields(self):
        schema = json.loads((bench.ROOT / 'docs/context-v2.schema.json').read_text('utf8'))
        for shape in schema['$defs'].values():
            if 'required' in shape:
                self.assertLessEqual(set(shape['required']), set(shape['properties']))

    def test_real_audit_control_and_failures(self):
        project = dict(name='demo', version='1', rust='1.72.0', defaults=['x'], edition='2021',
                       feature='x', control=False)
        qs = audit.questions(project)
        self.assertEqual([x[1] for x in qs], ['demo', '1.72.0', 'YES'])
        self.assertNotIn('demo', qs[-1][0])
        control = audit.questions(dict(project, feature='y', control=True))
        self.assertIn('demo', control[-1][0])
        self.assertEqual(control[-1][1], 'NO')
        arm = dict(passed=False, error='timeout')
        scores = audit.summarize([dict(agent='codex', control=True, memory=arm, normal=arm)])
        self.assertEqual(scores['codex']['memory']['incomplete'], 1)
        self.assertEqual(scores['codex']['memory']['success'], 0)

    def test_hook_delivery_wire_formats(self):
        ev = 'UserPromptSubmit'
        self.assertEqual(hooks.context('kimi-code', ev, b'hint\n'), 'hint')
        self.assertEqual(hooks.context('kimi-code', ev, b'{"message":"hint"}'), 'hint')
        wire = json.dumps(dict(hookSpecificOutput=dict(hookEventName=ev,
                                                        additionalContext='hint'))).encode()
        self.assertEqual(hooks.context('codex', ev, wire), 'hint')
        with self.assertRaises(AssertionError):
            hooks.context('codex', 'SessionStart', wire)

    def test_late_setup_write_is_not_a_resumed_turn(self):
        setup = {'class': 'main', 'seq': 1, 'answer': 'setup'}
        resumed = dict(setup, seq=2, answer='resumed')
        self.assertIsNone(clients.recorded_turn([setup], 2))
        for recorded in ([resumed], [resumed, setup], [setup, resumed]):
            self.assertEqual(clients.recorded_turn(recorded, 2), resumed)
        for invalid in ([resumed, resumed], [setup, dict(resumed, seq=3)]):
            with self.assertRaises(AssertionError):
                clients.recorded_turn(invalid, 3)

    def test_audit_labels_are_fixed_before_outcomes(self):
        self.assertFalse({x[0] for x in audit.CASES} & {x[0] for x in audit.HOLDOUT})
        case = dict(name='tokio', version='1', defaults=[], edition='2021', rust='1.71', control=False)
        tag = audit.label(case, len)
        self.assertEqual(tag, dict(indices=[1], extra=len(audit.assignment(case)[1][0])))
        self.assertEqual(audit.label(dict(case, name='url', edition='2018', control=True),
                                     len)['indices'], [0, 1])
        with self.assertRaises(AssertionError):
            audit.label(dict(case, defaults=['full']), len)

    def test_audit_never_drops_failures_or_guesses_truncated_history(self):
        turn = dict(usage=dict(input_fresh=10), publication=False, matched=True, calls=0, ms=3)
        base = dict(turns=[turn] * 3, fallback=0, v2=0, receipts=0, passed=True)
        candidate = dict(base, v2=2, receipts=2, last_phase='preserved', passed=False,
                         actions=dict(preserve=2, append=0, replace=0))
        pairs = [dict(project='tokio', control=False, agent=agent, normal=base, memory=candidate)
                 for agent in ('codex', 'kimi-code')]
        labels = {'tokio': dict(extra=14)}
        measured = audit.episodes(pairs, labels)
        self.assertEqual(measured[0]['candidate']['fresh'], 30)
        self.assertEqual(bench.client_acceptance(measured)['clients']['codex']['broken'], 1)
        for invalid in [pairs[:1], pairs + pairs]:
            with self.assertRaises(AssertionError):
                audit.episodes(invalid, labels)
        candidate['actions']['replace'] = 1
        with self.assertRaises(AssertionError):
            audit.episodes(pairs, labels)


if __name__ == '__main__':
    unittest.main()
