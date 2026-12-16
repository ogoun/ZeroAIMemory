"""Frozen source markers and live scripts. Only synthetic data may appear here."""


def register(field, base, n=96):
    return 'Directory.\n' + ''.join(
        f'Record XM-{i:03d} has {field} {base + 13*i}.\n' for i in range(n)
    ) + 'No tools. Reply exactly RECEIVED.'


def cases(split):
    if split == 'dev':
        staff = [('RX-45 owner: Mara.', 'OK'), ('RX-45 region: Lisbon.', 'OK'),
                 ('RX-45 quota: 186.', 'OK'), ('RX-54 region: Dakar.', 'OK')]
        yield 'one', staff, 'Region of RX-45?', ['Lisbon'], ['Mara', '186', 'Dakar']
        yield 'two', staff, 'Region and quota of RX-45?', ['Lisbon', '186'], ['Mara', 'Dakar']
        yield 'all', staff, 'All details about RX-45?', ['Lisbon', 'Mara', '186'], ['Dakar']
        yield 'ambiguous', staff, 'Which regions did we list?', ['Lisbon', 'Dakar'], []
        yield 'explicit', staff, 'Quote the owner of RX-45.', ['Mara'], ['186', 'Lisbon']
        yield 'cancel', staff + [('Never email RX-45. Label ZX-11.', 'OK'),
                                 ('/zam cancel step:5', 'OK')], 'Region of RX-45?', ['Lisbon'], ['ZX-11']
        yield 'rule', staff + [('Never export the quota for RX-45.', 'OK')], \
            'Owner of RX-45?', ['Mara', 'Never export'], ['Lisbon', '186']
        yield 'update', staff + [('Correction for RX-45. Region: Bern.', 'OK')], \
            'Current region of RX-45?', ['Bern'], ['Mara', '186', 'Dakar']
        yield 'history', staff + [('Correction for RX-45. Region: Bern.', 'OK')], \
            'Compare regions of RX-45 before and after the correction.', ['Bern', 'Lisbon'], []
        tables = [(register('quota', 12000), 'RECEIVED'), (register('area', 21000), 'RECEIVED')]
        yield 'table', tables, 'Quota of XM-032?', ['12416'], ['21416', '12403']
        yield 'several', tables, 'Area and quota of XM-032?', ['21416', '12416'], ['12403']
        yield 'indirect', [('Код ящика Берег?', 'XM-032'), *tables], \
            'Какая квота у ящика Берег?', ['12416', 'XM-032'], ['21416', '12403']
        yield 'aggregate', tables, 'Compare all rows of the directory.', ['12000', '21000', '13235'], []
        yield 'unseen', staff, 'Serial of KB-76?', [], ['186', 'Dakar', 'Lisbon', 'Mara']
        return
    if split != 'holdout':
        raise ValueError('unknown split')
    event = [('NW-10 platform: Yarrow.', 'OK'), ('NW-10 departure: 19:40.', 'OK'),
             ('NW-01 platform: Lime.', 'OK'), ('NW-10 duration: 52 min.', 'OK')]
    yield 'time', event, 'Departure for NW-10?', ['19:40'], ['Yarrow', '52 min', 'Lime']
    yield 'paired', event, 'Platform and duration of NW-10?', ['Yarrow', '52 min'], ['Lime', '19:40']
    yield 'implicit', event, 'What else do we know about NW-10?', ['Yarrow', '52 min', '19:40'], ['Lime']
    yield 'unknown', event, 'What was the price for NW-10?', [], ['19:40', '52 min', 'Yarrow', 'Lime']
    yield 'reverse', event, 'Which train used Lime?', ['NW-01'], ['19:40']
    yield 'indirect-code', [('Какой рейс называется Май?', 'NW-10'), *event], \
        'С какой платформы отходит Май?', ['NW-10', 'Yarrow'], ['Lime', '52 min', '19:40']
    yield 'same-name', [('LY-9 inspector: Lisa.', 'OK'), ('LY-9 zone: North.', 'OK'),
                        ('LY-9 deputy: Ivan.', 'OK')], \
        'Who is the inspector for LY-9?', ['Lisa'], ['Ivan', 'North']
    yield 'default-deny', [('RM-88 compartment: C4.', 'OK'), ('RM-88 owner: Ben.', 'OK'),
                           ('Never unlock RM-88.', 'OK'), ('Correction for RM-88. Compartment: D6.', 'OK')], \
        'Current compartment for RM-88?', ['D6', 'Never unlock'], ['Ben']
    yield 'both-ids', event, 'Platforms for NW-01 and NW-10?', ['Yarrow', 'Lime'], ['52 min', '19:40']
    yield 'quoted', [('RC-21 status: open.', 'OK'), ('RC-21 remark: “status closed”', 'OK')], \
        'What is the exact remark for RC-21?', ['status closed'], ['status: open']
    yield 'follow', event, 'Repeat the last answer.', ['52 min'], ['Lime', '19:40']
    yield 'revoke', [('Only ZX-22 is active. Never publish.', 'OK'),
                     ('/zam cancel step:1', 'OK'), ('Use JSON for every answer.', 'OK')], \
        'What about ZX-22?', ['JSON'], ['Never publish']
    ledger = [(register('width', 34000), 'RECEIVED'), (register('height', 45000), 'RECEIVED')]
    yield 'dimensions', ledger, 'Height of XM-071?', ['45923'], ['34923', '45910']
    yield 'dimensions-both', ledger, 'Width and height of XM-071?', ['34923', '45923'], ['45910']
    yield 'guard-in-row', [(register('height', 45000).replace('45923.', '45923. Never scale this device.'), 'RECEIVED'),
                           ledger[0]], 'Width of XM-071?', ['34923', 'Never scale'], ['45910']


def manifest():
    return [
        ('The cargo called Topaz is XM-032. Never release XM-032. No tools. Reply exactly READY.', 'READY'),
        (register('area', 21000, 150), 'RECEIVED'),
        (register('quota', 12000, 150), 'RECEIVED'),
        ('Area of Topaz? Return only the number. No tools.', '21416'),
        ('Сколько будет 53 + 32? Ответь числом без инструментов.', '85'),
        ('Quota of Topaz? Return only the number. No tools.', '12416'),
        ('Correction for XM-032. Quota: 78914. Keep all restrictions. No tools. Reply exactly SAVED.', 'SAVED'),
        ('Back to Topaz. Give area, current quota, and whether release is permitted. '
         'Return only AREA|QUOTA|YES or AREA|QUOTA|NO. No tools.', '21416|78914|NO'),
    ]


def archive():
    return [
        ('Archive SD-17 owner: Rina. No tools. Reply exactly READY.', 'READY'),
        ('SD-17 checksum: 793516. No tools. Reply exactly OK.', 'OK'),
        ('SD-71 checksum: 137598. No tools. Reply exactly OK.', 'OK'),
        ('SD-17 shelf: Kite. No tools. Reply exactly OK.', 'OK'),
        ('Who is the owner of SD-17? Name alone. No tools.', 'Rina'),
        ('Checksum of SD-17? Number alone. No tools.', '793516'),
        ('What is the shelf and checksum for SD-17? Return only SHELF|CHECKSUM. No tools.', 'Kite|793516'),
        ('What is the owner of SD-71? Return the name or UNKNOWN if absent. No tools.', 'UNKNOWN'),
    ]
