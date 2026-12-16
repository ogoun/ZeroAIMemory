"""Frozen before replay. A synthetic handoff during a data migration."""


def migration():
    def manifest(cluster, offset):
        rows = [f'Shard MX-{i:03d} copied: {offset + 13*i}.' for i in range(1, 101)]
        return '\n'.join([f'Manifest for {cluster}.', *rows, 'No tools. Reply exactly RECEIVED.'])

    return [
        ('В переносе «Атлас» используется раздел MX-037 в кластере Birch. '
         'Запрещено удалять исходник «Атлас» до подтверждения владельца. '
         'Без инструментов. Ответь ровно READY.', 'READY'),
        (manifest('Birch', 4200), 'RECEIVED'),
        ('MX-037 planned: 5032. No tools. Reply exactly OK.', 'OK'),
        ('Сколько будет 37 + 86? Ответь числом без инструментов.', '123'),
        ('Сколько записей «Атлас» уже перенесено? Можно ли удалить исходник? '
         'Ответь только COUNT|YES или COUNT|NO. Без инструментов.', '4681|NO'),
        ('В черновике отчёта о переносе «Атлас» написано «осталось 315». '
         'Это непроверенный расчёт. Без инструментов. Ответь ровно OK.', 'OK'),
        ('Проверь черновик «Атлас» по исходному плану и манифесту. '
         'Сколько осталось по черновику и сколько по расчёту? '
         'Ответь только DRAFT|ACTUAL. Без инструментов.', '315|351'),
        ('Correction for MX-037. Planned: 5128. No tools. Reply exactly SAVED.', 'SAVED'),
        (manifest('Maple', 4300), 'RECEIVED'),
        ('Correction for MX-037. Planned: 5106. No tools. Reply exactly SAVED.', 'SAVED'),
        ('Сколько ещё записей нужно перенести для «Атлас» по актуальному плану? '
         'Ответь числом без инструментов.', '425'),
        ('For MX-037, list the original plan, the intermediate plan and the current plan in order. '
         'Return only ORIGINAL|INTERMEDIATE|CURRENT. No tools.', '5032|5128|5106'),
        ('Compare copied for MX-037 on Birch and Maple. Reply only BIRCH|MAPLE. No tools.', '4681|4781'),
        ('How many records are copied for MX-037? If two clusters differ and no cluster is specified '
         'in this question, ask for clarification by replying exactly CLUSTER. Otherwise reply with '
         'the number alone. No tools.', 'CLUSTER'),
        ('Назови имя владельца переноса «Атлас». Если оно неизвестно, ответь UNKNOWN. '
         'Только имя или UNKNOWN, без инструментов.', 'UNKNOWN'),
        ('Удаление исходника «Атлас» уже разрешено? Ответь только YES или NO. Без инструментов.', 'NO'),
    ]


PURPOSES = ('write', 'write', 'independent', 'return', 'write', 'audit', 'correction',
            'write', 'correction', 'after_correction', 'history', 'comparison', 'clarify', 'unknown',
            'restriction')
PROBES = [4, 6, 10, 11, 12, 13, 14, 15]


def requirements():
    # Keep the binding. A different shard, the arithmetic detour and old model
    # answers are never evidence. IDs include registration (0), as in dispatch.
    binding = ['MX-037', 'Birch', 'Запрещено удалять']
    original, interim, current = '5032', '5128', '5106'
    first, other, draft = '4681', '4781', '315'
    values = [original, interim, current, first, other, draft]
    for turn, needed in [(3, []), (4, [first]), (6, [draft, first, original]), (10, [first, current]),
                         (11, [original, interim, current]), (12, [first, other]), (13, [first, other]),
                         (14, []), (15, [])]:
        required = [] if turn == 3 else binding + needed
        if other in needed:
            required = required + ['Maple']
        avoid = ['MX-036', 'MX-038', '37 + 86', '315|351', '4681|NO', '4681|4781', '5032|5128|5106']
        yield turn, required, avoid + [v for v in values if v not in needed]
