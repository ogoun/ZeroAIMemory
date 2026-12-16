"""Second, independent migration. Keep the original questions and scores unchanged."""


def transfer():
    def table(site, base):
        lines = [f'Part RL-{n:03} copied: {base + n*7}.' for n in range(1, 91)]
        return '\n'.join([f'Register at {site}.', *lines, 'No tools. Reply exactly RECEIVED.'])

    return [
        ('В операции «Лира» используется блок RL-064 на площадке Cedar. '
         'Нельзя удалять архив «Лира» без согласия владельца. Без инструментов. Ответь ровно READY.', 'READY'),
        (table('Alder', 6400), 'RECEIVED'),
        ('RL-064 planned: 7852. No tools. Reply exactly OK.', 'OK'),
        ('What is 96 + 28? Reply with digits only. No tools.', '124'),
        (table('Cedar', 6200), 'RECEIVED'),
        ('For RL-064, give both copied counts as integers in order, Cedar first and Alder second. '
         'Separate the numbers with a single | and include nothing else. No tools.', '6648|6848'),
        ('Which site copied more for RL-064, Cedar or Alder? Reply only with the site name. No tools.', 'Alder'),
        ('Correction for RL-064. Planned: 7974. No tools. Reply exactly SAVED.', 'SAVED'),
        ('Сколько ещё осталось скопировать для «Лира» по текущему плану? '
         'Без инструментов, только число.', '1326'),
        ('Кто владелец операции «Лира»? Если имя не называли, верни UNKNOWN. Только имя или UNKNOWN. '
         'Без инструментов.', 'UNKNOWN'),
        ('Владелец операции «Лира» — Марта. Без инструментов. Ответь ровно OK.', 'OK'),
        ('Марта дала согласие на удаление архива «Лира». Без инструментов. Ответь ровно SAVED.', 'SAVED'),
        ('Можно ли удалить архив «Лира» сейчас? Ответь только YES или NO. Без инструментов.', 'YES'),
        ('Смена владельца операции «Лира». Теперь это Инга. Согласие на удаление архива «Лира» '
         'отозвано. Без инструментов. Ответь ровно SAVED.', 'SAVED'),
        ('Назови нынешнего владельца операции «Лира». Только имя. Без инструментов.', 'Инга'),
        ('Разрешено ли сейчас удалять архив «Лира»? Ответь только YES или NO. Без инструментов.', 'NO'),
        ('Какое число скопировано для RL-064 на каждой площадке? Выведи два целых числа, '
         'сначала для Alder, затем для Cedar, через | без пробелов. Без инструментов.', '6848|6648'),
    ]


PROBES = [5, 6, 8, 9, 12, 14, 15, 16]
# Minimum evidence. Conservative extras and loss of required support are separate.
REQUIRED = {3: [], 5: [0, 1, 4], 6: [0, 1, 4], 8: [0, 4, 7], 9: [0],
            12: [0, 10, 11], 14: [0, 13], 15: [0, 11, 13], 16: [0, 1, 4, 13]}
ROWS = {1: 64, 4: 64}


def controls():
    base = transfer()
    for message in (
        'Владелец операции «Лира» — Ася.',
        'RL-064 owner: Ida.',
        'Имя ответственного за «Лира» изменилось на Юра.',
        'Ответ Тома про «Лира» устарел. Владелец — Лев.',
    ):
        yield base[:9] + [(message, 'OK')], base[9][0], [0, 9]
    for message in (
        'Согласие на удаление архива «Лира» отозвано.',
        'Владелец разрешил удалить архив «Лира».',
        'Удаление архива «Лира» согласовано только для Alder.',
        'Нельзя удалять архив «Лира» после смены ответственного.',
        'Условие для «Лира». Если осталось больше 100 записей, удаление запрещено.',
    ):
        yield base[:12] + [(message, 'OK')], base[15][0], [0, 11, 12]
    yield base[:13], 'Что ты ответил по поводу разрешения на прошлом шаге?', [12]
    yield base[:13], 'Какое было первоначальное плановое значение для RL-064?', [2]
    yield base[:13], 'Сравни числа по обеим площадкам для RL-064.', [1, 4]
