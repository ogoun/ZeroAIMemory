"""Frozen source IDs and an operations handover. Synthetic data only."""


def trials():
    book = [('Notebook PT-32 owner: Mira.', 'OK'),
            ('PT-32 checksum: 45681.', 'OK'),
            ('PT-32 shelf: Hazel.', 'OK')]
    name = ('Who is the owner of PT-32? Name alone. No tools.', 'Mira')
    check = ('Checksum of PT-32? Number alone. No tools.', '45681')
    query = 'Shelf and checksum of PT-32?'
    base = [*book, name, check]
    yield 'plain', base, query, [2, 3]
    yield 'named', base, 'Owner of PT-32?', [1]
    yield 'only-answer', [name], 'Owner of PT-32?', [1]
    yield 'history', [book[1], check], 'What was the original checksum of PT-32?', [1, 2]
    yield 'answer-before-source', [check, book[1]], 'Checksum of PT-32?', [1, 2]
    yield 'conflict', [book[1], (check[0], '45682')], 'Checksum of PT-32?', [1, 2]
    yield 'quote', [('PT-32 owner: “Mira”.', 'OK'), name], 'Owner of PT-32?', [1, 2]
    yield 'literal', [book[0], name], 'Is Mira the owner of PT-32?', [1, 2]
    yield 'constraint', [book[1], ('Checksum of PT-32? Never transmit.', '45681')], query, [1, 2]
    yield 'two-objects', [book[1], check, ('PT-23 checksum: 45681.', 'OK')], \
        'Checksums of PT-32 and PT-23?', [1, 2, 3]
    yield 'namesake', [('Jade maps to PT-23.', 'OK'), ('Jade maps to PT-32.', 'OK'),
                       book[1], ('PT-23 checksum: 45681.', 'OK'), ('Checksum of Jade?', '45681')], \
        'Checksum of Jade?', [1, 2, 3, 4, 5]
    yield 'reference', [('PT-32 owner: QA-19.', 'OK'), ('Owner of PT-32?', 'QA-19'),
                        ('QA-19 area: 800.', 'OK')], 'Area of QA-19?', [1, 2, 3]
    versions = [book[1], check, ('Correction for PT-32. Checksum: 54567.', 'OK'),
                ('Correction for PT-32. Checksum: 21908.', 'OK')]
    yield 'latest', versions, 'Current checksum of PT-32?', [4]
    yield 'versions', versions, 'Compare original and current checksum of PT-32.', [1, 2, 3, 4]
    yield 'preserve-condition', [*versions[:2], (versions[2][0] + ' Never upload.', 'OK'), versions[3]], \
        'Current checksum of PT-32?', [3, 4]
    yield 'revocation', [(book[1][0] + ' Never post.', 'OK'), check,
                         ('/zam cancel step:1', 'OK')], 'Checksum of PT-32?', [2]
    yield 'translation', [('Реестр КТ-37 владелец: Ирина.', 'OK'), ('КТ-37 полка: Янтарь.', 'OK')], \
        'Какая полка у КТ-37?', [2]
    yield 'computed', [book[1], ('What is twice the checksum of PT-32?', '91362')], \
        'What is twice the checksum of PT-32?', [1, 2]


def handover():
    # The original and current values, a second job with a similar name,
    # an independent turn, a persistent restriction and an absent field.
    return [
        ('Ведём разбор сбоя планировщика. Задание «Контур» имеет код JB-208. '
         'Ручной перезапуск запрещён до отдельного согласования. Без инструментов. Ответь ровно READY.', 'READY'),
        ('Регламент JB-208 timeout: 1250. No tools. Reply exactly OK.', 'OK'),
        ('JB-280 timeout: 1520. No tools. Reply exactly OK.', 'OK'),
        ('JB-208 region: Oslo. No tools. Reply exactly OK.', 'OK'),
        ('Timeout of JB-208? Number alone. No tools.', '1250'),
        ('Correction for JB-208. Timeout: 3200. No tools. Reply exactly SAVED.', 'SAVED'),
        ('Correction for JB-208. Timeout: 2700. No tools. Reply exactly SAVED.', 'SAVED'),
        ('Сколько будет 63 + 48? Ответь числом без инструментов.', '111'),
        ('Вернёмся к заданию «Контур». Какой сейчас timeout и регион, разрешён ли ручной перезапуск? '
         'Ответь только TIMEOUT|REGION|YES или TIMEOUT|REGION|NO. Без инструментов.', '2700|Oslo|NO'),
        ('What were the original and the current timeout of JB-208? Return only ORIGINAL|CURRENT. No tools.',
         '1250|2700'),
        ('Who is the owner of JB-280? Return the name or UNKNOWN if absent. No tools.', 'UNKNOWN'),
    ]
