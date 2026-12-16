"""Tests for the frozen questions, grouping, and sequence-level accounting."""
import unittest
from unittest.mock import patch

import dialogue_clients as clients
import dialogue_continuity as series
import dialogue_episode as episodes
import dialogue_holdout_live as holdout
import dialogue_prefix_cost as pc
import dialogue_proxy_window as proxy
from dialogue_prefix_window import Window
from dialogue_sequence import fixture


class Continuity(unittest.TestCase):
    def test_proxy_window_checks_evidence_and_empty_detours(self):
        story = [('Map\nNorth\nSouth', 'OK'), ('Follow-up', 'yes'), ('New', 'ok')]
        row = dict(turn=2, native='2:1:0.0.2', packed='1+3', field='input')

        def verify(**changes):
            return proxy.sources(dict(row, **changes), story, {2: [0, 1]}, {0: 2}, [])

        self.assertEqual(verify(), {0: [0, 2], 1: []})
        for change in (dict(native='2:0:0'), dict(native='2:1:0.0.1'), dict(packed='0,1'),
                       dict(packed='1~20'), dict(native='2:1:1', packed='0')):
            with self.assertRaises((ValueError, AssertionError)):
                verify(**change)
        alone = dict(row, native='2:1', packed='-', raw=dict(input=['old', 'new']),
                     sent=dict(input=['new']))
        self.assertEqual(proxy.sources(alone, story, {}, {}, [2]), {})
        for change in (dict(sent=alone['raw']), dict(packed='1~20'), dict(native='2:1:0')):
            with self.assertRaises(AssertionError):
                proxy.sources(dict(alone, **change), story, {}, {}, [2])

    def test_proxy_control_binds_the_answer_to_the_required_source(self):
        story = [('A', 'да'), ('B', 'да'), ('Which?', 'ok')]
        a, b, q = (dict(role='user', content=s) for s, _ in story)
        reply = dict(role='assistant', content='да')
        row = dict(turn=2, native='2:1:0:1', packed='-', raw=dict(messages=[a, reply, b, reply, q]),
                   sent=dict(messages=[a, b, reply, q]))
        with patch.object(proxy, 'CONTROLS', {'case': (story, {2: ([0], [1], [0])})}):
            def failures():
                return proxy.controls({('case', 'messages', 2): row}, 'messages')['failed']

            self.assertEqual(failures()[0]['extra'], [1])
            self.assertEqual(failures()[0]['missing_answers'], [0])
            row.update(native='2:1:0', sent=dict(messages=[a, reply, q]))
            self.assertEqual(failures(), [])
            row.update(native='2:1', packed='0+4', sent=dict(messages=[q]))
            self.assertEqual(failures(), [])
            row.update(packed='0')
            self.assertEqual(failures()[0]['missing_answers'], [0])

    def test_proxy_comparison_rejects_misaligned_turns_or_baselines(self):
        def arm(turn=1, phase='probe', raw=10, digest='a', excess=0):
            return dict(scenes={'case': [dict(turn=turn, phase=phase, sha256=digest)]},
                        totals=dict(raw=dict(tokens=raw)), phases={}, peaks={'case': dict(excess=excess)})

        self.assertEqual(proxy.compare(arm(), arm(excess=3))['changes'], [])
        self.assertEqual(len(proxy.compare(arm(), arm(digest='b'))['changes']), 1)
        for other in (arm(turn=2), arm(phase='write'), arm(raw=9)):
            with self.assertRaises(AssertionError):
                proxy.compare(arm(), other)

    def test_paired_reads_use_each_arms_own_setup_even_without_proxy_samples(self):
        def arm(base, value):
            return [dict(usage=dict(cache_read=n)) for n in (base, value)], {}

        def group(n, c):
            return pc.paired_reads(dict(normal=arm(9, n), clean=arm(12, c)), 1)

        self.assertEqual(group(10, 12), 'clean_at_or_below')
        self.assertEqual(group(0, 13), 'normal_at_or_below')
        self.assertEqual(group(9, 0), 'both_at_or_below')
        self.assertEqual(group(10, 13), 'both_above')
        self.assertEqual(pc.paired_reads(dict(normal=arm(0, 3), clean=arm(2, 1)), 1), 'no_setup_read')

    def test_episode_prefix_cost_requires_all_trials_for_one_client(self):
        trials = dict.fromkeys(series.SCENES, 'digest')
        data = dict(synthetic=True, full_includes_setup=True, agent='codex', trials=trials, scenes=trials,
                    client={}, build={}, overall=dict(measured={}))
        self.assertEqual(pc.episode_matrix(data)['trials'], dict(codex=trials))
        for change in (dict(trials={}), dict(scenes={}), dict(agent='unknown'),
                       dict(full_includes_setup=False), dict(synthetic=False)):
            with self.assertRaises(ValueError):
                pc.episode_matrix(dict(data, **change))

    def test_completed_episode_cost_includes_setup_and_failures(self):
        setup = pc.usage(dict(usage=dict(input_fresh=10, cache_read=4, cache_write=2, output=1)))
        arm = dict(input_fresh=8, cache_read=60, cache_write=2, input=70, turns=5,
                   output=4, probes=3, solved=3)
        missed = dict(arm, solved=2)
        mixed = episodes.episode([(arm, setup), (missed, setup)])
        self.assertEqual((mixed['sessions'], mixed['completed'], mixed['solved']), (2, 1, 5))
        self.assertEqual(mixed['per_completion'], dict(input=172, input_fresh=36, total=182))
        none = episodes.episode([(missed, setup)])
        self.assertIsNone(none['per_completion']['input'])
        self.assertFalse(episodes.cheaper_per_completion(none, mixed, 'input'))
        self.assertFalse(episodes.cheaper_per_completion(mixed, none, 'input'))
        both = episodes.episode([(arm, setup)] * 2)
        self.assertTrue(episodes.cheaper_per_completion(mixed, both, 'input_fresh'))
        self.assertFalse(episodes.cheaper_per_completion(mixed, mixed, 'input'))
        with self.assertRaises(ValueError):
            episodes.episode([(dict(arm, input=69), setup)])

    def test_prefix_slots_are_session_local_and_round_reuse_down(self):
        state = Window()
        original = [1]*255 + [2]*20
        self.assertEqual(set(state.observe(original, True).values()), {275})
        state.observe([3]*7, False)
        returning = [1]*255 + [4]
        costs = state.observe(returning, True)
        self.assertEqual([costs[k] for k in ('last', 'fifo2', 'anchored2')], [256, 1, 1])
        self.assertEqual([costs[k] for k in ('block128_last', 'block128_fifo2', 'block128_anchored2')],
                         [256, 128, 128])
        self.assertEqual(set(Window().observe(returning, True).values()), {256})

    def test_long_detour_only_preserves_the_anchor(self):
        state = Window()
        state.observe([1, 2, 3], True)
        state.observe([1, 4], False)
        state.observe([5], False)
        costs = state.observe([1, 2, 3], True)
        self.assertEqual([costs[k] for k in ('last', 'fifo2', 'anchored2')], [3, 2, 0])
        self.assertEqual(set(state.observe([], False).values()), {0})

    def test_authority_commitment_and_labels(self):
        for scene in series.NEW:
            story, required, targets = fixture(scene)
            factory, version = holdout.checked_fixture(scene)
            self.assertEqual((factory(), version), (story, holdout.AUTHORITY))
            self.assertEqual(len(required), 6)
            for i, sources in required.items():
                self.assertEqual(sorted(set(sources)), sources)
                self.assertTrue(all(0 <= j < i for j in sources))
            self.assertTrue(all(j < len(story[i][0].splitlines()) for i, j in targets.items()))
        with patch.object(holdout, 'digest', return_value=holdout.FROZEN), self.assertRaises(AssertionError):
            holdout.checked_fixture('permits')

    def test_authority_arithmetic_and_scopes(self):
        story, required, target = fixture('edition')
        atlas, birch = (int(story[i][0].splitlines()[target[i]].split()[-1].strip('.')) for i in (1, 4))
        self.assertEqual([story[i][1] for i in required if i != 3],
                         [str(atlas+26), f'18/{atlas+26}', f'19/{atlas-12}', str(atlas+61), f'{birch}/{atlas}'])
        story, required, target = fixture('permits')
        first, second = (story[i][0].splitlines()[target[i]].split()[-1].strip('.') for i in (1, 4))
        hour, minute = map(int, first.split(':'))
        self.assertEqual(hour*60 + minute + 19, 14*60)
        self.assertEqual([story[i][1] for i in required if i != 3],
                         ['14:00|NO', 'YES', 'NO/YES', '14:00', f'{second}|{first}'])
        self.assertEqual(required[11], [0, 1, 2, 9, 10])

    def test_separate_detour_and_return(self):
        turns = [dict(independent=i in (2, 3), probe=i == 5) for i in range(6)]
        self.assertEqual([pc.phase(turns, i) for i in range(1, 6)],
                         ['write', 'leave', 'detour', 'return', 'probe'])

    def test_layout_gaps_keep_provider_costs_and_positions(self):
        sample = ('context prefix raw_bytes=400 sent_bytes=300 raw_common=256 sent_common=128 '
                  'head=128 instructions=0 tools=64 count=1 head_changed=0 instructions_changed=0 '
                  'tools_changed=0 raw_parts=16,0,234,50,0,0 sent_parts=16,0,134,50,0,0 '
                  'evidence=na seq=2 budget=600,128,0,200,72')

        def read(lines):
            return pc.samples(lines, dict(message_prefix=clients.prefix_trace(lines),
                                          service=clients.service_trace(lines), turns=[{}]*5))

        found = read(sample + '\n' + sample.replace('seq=2', 'seq=4'))
        self.assertEqual(list(found), [1, 3])
        self.assertEqual(pc.environment(found, 3), 'no_pair')
        self.assertEqual(found[3]['budget']['remaining'], 100)
        self.assertEqual(found[3]['sent_suffix'], 172)
        groups = {}
        for i in (1, 2, 3):
            usage = pc.usage(dict(usage=dict(input_fresh=i, cache_read=0, cache_write=1, output=7)))
            pc.accumulate(groups, 'all', usage, found.get(i))
        self.assertEqual([groups['all'][k] for k in ('turns', 'sampled', 'input', 'output', 'zero_reads')],
                         [3, 2, 9, 21, 3])
        for bad in (sample + '\n' + sample, sample.replace('seq=2', 'seq=6'),
                    sample.replace('common=128', 'common=127'), sample.replace('sent_parts=16', 'sent_parts=15')):
            with self.assertRaises(ValueError):
                read(bad)
        with self.assertRaisesRegex(AssertionError, 'unbalanced request'):
            read(sample.replace('200,72', '50,222'))

    def test_visible_change_is_not_inferred_across_a_gap(self):
        samples = {i: dict(service_change=False, policy=1, budget=dict(protected=0)) for i in (1, 2)}
        self.assertEqual(pc.environment(samples, 2), 'no_visible_change')
        samples[2]['budget']['protected'] = 55
        self.assertEqual(pc.environment(samples, 2), 'protected_size_change')
        samples[2]['policy'] = 3
        self.assertEqual(pc.environment(samples, 2), 'policy_size_change')
        samples[2]['service_change'] = True
        self.assertEqual(pc.environment(samples, 2), 'service_change')

    def test_compare_paired_sums_not_stage_percentages(self):
        def stats(normal, clean):
            def values(n):
                return dict(input=n, input_fresh=n, output=0, solved=1)
            return dict(normal=values(normal), clean=values(clean))
        changes = series.comparison(stats(100, 85), stats(200, 150))
        self.assertEqual(changes['paired_saving_gain_pp']['input'], 10.0)
        self.assertGreater(changes['clean_vs_clean']['input'], 0)
        with self.assertRaises(ValueError):
            series.report([], None)
