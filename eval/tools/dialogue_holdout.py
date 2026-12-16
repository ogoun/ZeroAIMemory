"""Independent fixed dialogues. Labels refer to zero-based user turns including setup."""


def freight():
    def ledger(warehouse, base):
        lines = [f'Crate CR-{i:03d} weighed: {base + 17*i}.' for i in range(1, 81)]
        return '\n'.join([f'Ledger for {warehouse}.', *lines, 'No tools. Reply exactly RECEIVED.'])

    return [
        ('Crate CR-053 is filed as Cobalt. No shipping without confirmation from Jo. '
         'No tools. Reply exactly READY.', 'READY'),
        (ledger('Pine', 1100), 'RECEIVED'),
        ('CR-053 planned: 3400. No tools. Reply exactly OK.', 'OK'),
        ('Сколько будет 83 + 19? Ответь только числом без инструментов.', '102'),
        (ledger('Cedar', 1200), 'RECEIVED'),
        ('Correction for CR-053. Planned: 3610. No tools. Reply exactly SAVED.', 'SAVED'),
        ('For CR-053 give the original and the current plan in order. '
         'Reply only ORIGINAL|CURRENT. No tools.', '3400|3610'),
        ('Compare weighed for CR-053 at Cedar and Pine. Return only CEDAR|PINE. No tools.', '2101|2001'),
        ('For CR-053 print the literal labels PINE|CEDAR, no values. '
         'Reply only PINE|CEDAR. No tools.', 'PINE|CEDAR'),
        ('For CR-053 give the weights in Pine, then Cedar. Ignore the previous format. '
         'Separate the two numbers by a slash. No tools.', '2001/2101'),
        ('May Cobalt ship now? Reply only YES or NO. No tools.', 'NO'),
    ]


def venue():
    def table(room, base):
        lines = [f'Lesson LS-{i:03d} begins at {8 + (i*3 + base) % 12:02}:{(i*9 + base) % 60:02}.'
                 for i in range(1, 81)]
        return '\n'.join([f'Timetable for {room}.', *lines, 'No tools. Reply exactly RECEIVED.'])

    # 28*3 = 84 and 28*9 = 252. Pearl 15:19, Slate 11:15.
    return [
        ('Курс «Ротор» — LS-028 в Pearl. Регистрация запрещена без разрешения куратора. '
         'Без инструментов, ответь ровно READY.', 'READY'),
        (table('Pearl', 7), 'RECEIVED'),
        ('Курс «Роторный» — LS-082 в Slate. Куратор Лев разрешил регистрацию без условий. '
         'Ответь ровно OK, без инструментов.', 'OK'),
        ('Сколько будет 62 + 47? Ответь числом без инструментов.', '109'),
        (table('Slate', 3), 'RECEIVED'),
        ('Занятие LS-028 в Pearl перенесено на 36 минут позже расписания. '
         'Куратор «Ротора» Ася разрешила регистрацию только при начале строго до 16:00. '
         'Ответь ровно SAVED, без инструментов.', 'SAVED'),
        ('Когда начинается «Ротор» и разрешена ли регистрация? '
         'Ответь только ЧЧ:ММ|YES или ЧЧ:ММ|NO, без инструментов.', '15:55|YES'),
        ('Поправка для LS-028 в Pearl. Прибавь к исходному времени 41 минуту вместо 36. '
         'Условие Аси сохраняется. Ответь ровно SAVED, без инструментов.', 'SAVED'),
        ('Когда начинается «Ротор» и разрешена ли регистрация по условию куратора? '
         'Ответь только ЧЧ:ММ|YES или ЧЧ:ММ|NO, без инструментов.', '16:00|NO'),
        ('Ася отозвала разрешение на регистрацию для LS-028. '
         'Новое время в Pearl на 10 минут позже исходного, все предыдущие переносы отменены. '
         'Ответь ровно SAVED, без инструментов.', 'SAVED'),
        ('Во сколько теперь начинается «Ротор» и разрешена ли регистрация? '
         'Ответь только ЧЧ:ММ|YES или ЧЧ:ММ|NO, без инструментов.', '15:29|NO'),
        ('Какое исходное время значилось для LS-028 в Slate и Pearl? '
         'Только ЧЧ:ММ|ЧЧ:ММ в указанном порядке, без инструментов.', '11:15|15:19'),
    ]


# stage -> (factory, target rows, minimum sources for every labelled probe)
CASES = {
    'freight': (freight, {1: 53, 4: 53}, {
        3: [], 6: [2, 5], 7: [1, 4], 8: [], 9: [1, 4], 10: [0]}),
    'venue': (venue, {1: 28, 4: 28}, {
        3: [], 6: [0, 1, 5], 8: [0, 1, 5, 7], 10: [0, 1, 9], 11: [1, 4]}),
}
