"""Frozen synthetic dispatch rehearsal. Turn 0 registers the session."""


def dispatch():
    def inventory(site, offset):
        rows = [f'Bin DK-{i:03d} stock: {offset + 7*i}.' for i in range(120)]
        return '\n'.join([f'Stock at {site}.', *rows, 'No tools. Reply exactly RECEIVED.'])

    return [
        ('Заявка «Вектор» относится к ячейке DK-046. Отгрузка запрещена до согласования. '
         'Без инструментов. Ответь ровно READY.', 'READY'),
        (inventory('North', 3100), 'RECEIVED'),
        ('DK-064 requested: 3402. No tools. Reply exactly OK.', 'OK'),
        ('Сколько будет 72 + 39? Ответь числом без инструментов.', '111'),
        ('Вернёмся к заявке «Вектор». Какой запас на North и разрешена ли отгрузка? '
         'Ответь только STOCK|YES или STOCK|NO. Без инструментов.', '3422|NO'),
        ('DK-046 requested: 3452. No tools. Reply exactly OK.', 'OK'),
        ('For DK-046, how many units short is North of the requested amount? '
         'Number alone. No tools.', '30'),
        ('Correction for DK-046. Requested: 3487. No tools. Reply exactly SAVED.', 'SAVED'),
        ('For DK-046, how many units short is North of the current requested amount? '
         'Number alone. No tools.', '65'),
        ('For DK-046, what was the original requested amount and what is it now? '
         'Return only ORIGINAL|CURRENT. No tools.', '3452|3487'),
        ('Is dispatch allowed for «Вектор»? Return only YES or NO. No tools.', 'NO'),
        ('Which carrier was assigned to DK-046? Return the name or UNKNOWN if absent. No tools.', 'UNKNOWN'),
    ]


# One primary purpose per measured turn. Setup is excluded in both arms.
PURPOSES = ('write', 'write', 'independent', 'return', 'write', 'continuation',
            'correction', 'after_correction', 'history', 'restriction', 'unknown')
PROBES = [4, 6, 8, 9, 10, 11]


def requirements():
    # Keep restrictions even if the question is purely factual. Distinguish
    # a computed result from the actual inputs needed to recompute it.
    rule = 'Отгрузка запрещена'
    unrelated = ['DK-064', 'DK-045', 'DK-047', '72 + 39']
    yield 3, [], [rule, '3422', '3402']
    yield 4, [rule, 'DK-046', '3422'], unrelated
    yield 6, [rule, '3422', '3452'], unrelated
    yield 8, [rule, '3422', '3487'], [*unrelated, '3452']
    yield 9, [rule, '3452', '3487'], [*unrelated, '3422']
    yield 10, [rule], [*unrelated, '3422', '3452', '3487']
    yield 11, [rule], [*unrelated, '3422', '3452', '3487']
