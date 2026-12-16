"""Independent evidence labels. One-based source numbers include registration."""
from dataclasses import dataclass


@dataclass(frozen=True)
class Case:
    name: str
    steps: list
    query: str
    sources: dict  # role -> required original step numbers
    avoid: tuple = ()  # individual values that must not leak via another block


def cases():
    sources = [('LN-83 budget: 860.', 'OK'), ('LN-83 spent: 274.', 'OK')]
    query = 'For LN-83, what is budget minus spent? Number alone.'
    computed = (query, '586')
    wrong = (query, '568')
    revision = ('Correction for LN-83. Budget: 901.', 'SAVED')
    second = ('Correction for LN-83. Budget: 944.', 'SAVED')
    changed = sources + [computed, revision]
    current = 'For LN-83, what is current budget minus spent? Number alone.'
    yield Case('recompute', sources + [computed], current, dict(inputs=[1, 2]), ('586',))
    yield Case('mismatch', sources + [wrong], current, dict(inputs=[1, 2], conflict=[3]))
    yield Case('why', sources + [computed], 'Explain your answer about LN-83. Show the calculation.',
               dict(inputs=[1, 2], reference=[3]))
    yield Case('quoted', sources + [computed], 'Where did 586 come from for LN-83?',
               dict(inputs=[1, 2], reference=[3]))
    yield Case('no-source', sources[1:] + [computed], current, dict(inputs=[1], unverified=[2]))
    yield Case('two-edits', changed + [(current, '627'), second], current,
               dict(inputs=[2], current=[6]), ('860', '901', '586', '627'))
    yield Case('edit-trail', changed + [(current, '627'), second],
               'For LN-83, what was the original budget and what is it now? Return only ORIGINAL|CURRENT.',
               dict(original=[1], corrections=[4, 6]), ('586', '627', '274'))
    yield Case('wrong-before-edit', sources + [wrong, revision], current,
               dict(original=[1], inputs=[2], conflict=[3], current=[4]))
    yield Case('explain-after-edit', changed, 'Explain the previous calculation of budget minus spent for LN-83.',
               dict(inputs=[1, 2], reference=[3], current=[4]))
    yield Case('uncertain', sources + [('LN-83 spent: 289.', 'OK'), computed], current,
               dict(inputs=[1, 2, 3], unverified=[4]))
    yield Case('side-condition', sources + [(query + ' Never transfer funds.', '586')], current,
               dict(inputs=[1, 2], restriction=[3]))
    yield Case('unit', [('LN-83 budget: 860 kg.', 'OK'), *sources[1:], computed], current,
               dict(inputs=[1, 2], unverified=[3]))
    yield Case('other-object', sources + [computed, ('LN-38 budget: 731.', 'OK')],
               'Compare budget for LN-38 and LN-83.', dict(inputs=[1, 4], unverified=[3]))
    yield Case('new-labels', [('ER-8 arrivals: 119.', 'OK'), ('ER-8 departures: 42.', 'OK'),
               ('For ER-8, what is arrivals minus departures? Number alone.', '77')],
               'For ER-8, what is current arrivals minus departures? Number alone.', dict(inputs=[1, 2]), ('77',))
    yield Case('ru', [('КТ-31 квота: 728.', 'Принято'), ('КТ-31 расход: 413.', 'Принято'),
               ('Для КТ-31, сколько будет квота минус расход? Ответь числом.', '315')],
               'Для КТ-31, сколько будет квота минус расход? Ответь числом.', dict(inputs=[1, 2]), ('315',))
    policy = [('Orchid maps to PL-54.', 'OK'), ('Never publish Orchid.', 'OK')]
    allowed = 'Is publication allowed for Orchid? Return only YES or NO.'
    yield Case('in-force', policy + [(allowed, 'NO')], allowed, dict(link=[1], restriction=[2]))
    yield Case('revoked', policy + [(allowed, 'NO'), ('/zam cancel step:2', 'OK')],
               allowed, dict(link=[1]), ('Never publish', 'A: NO'))
    yield Case('separate-rules', policy + [('Never export Orchid.', 'OK'), ('/zam cancel step:2', 'OK')],
               'Is export allowed for Orchid?', dict(link=[1], restriction=[3]), ('Never publish',))
    yield Case('quoted-command', policy + [('Example only — /zam cancel step:2', 'OK')],
               allowed, dict(link=[1], restriction=[2]))
    yield Case('new-condition', policy + [(allowed, 'NO'), ('Orchid publication now requires two signatures.', 'OK')],
               allowed, dict(link=[1], restriction=[2], reference=[3], condition=[4]))
    yield Case('conditional', [('Never publish Orchid if PL-54 quota is below 50.', 'OK'),
               ('PL-54 quota: 31.', 'OK')], allowed, dict(restriction=[1], inputs=[2]))
    yield Case('quoted-grant', policy + [('Read the quoted statement for Orchid: "Publication allowed".', 'OK')],
               allowed, dict(link=[1], restriction=[2], quotation=[3]))
