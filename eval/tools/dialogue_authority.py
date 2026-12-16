"""Frozen before changes to selection. Source numbers include registration (turn zero)."""


def edition():
    def index(site, offset):
        rows = [f'Item BK-{i:03d} pages: {offset + (i*37) % 211}.' for i in range(1, 113)]
        return '\n'.join([f'Initial index for {site}.', *rows, 'No tools. Reply exactly RECEIVED.'])

    # 47 * 37 = 1739 = 8 * 211 + 51. Atlas 251, Birch 351.
    return [
        ('The book Finch is BK-047 at Atlas. Only Ruth can revise page counts at Atlas. '
         'At each site the highest authorized revision number wins, even if it arrives first. '
         'Deltas are always relative to the initial index. No tools. Reply exactly READY.', 'READY'),
        (index('Atlas', 200), 'RECEIVED'),
        ('Ruth at Atlas, revision 18 for BK-047: add 26 pages. No tools. Reply exactly SAVED.', 'SAVED'),
        ('What is 49 + 66? Reply only digits. No tools.', '115'),
        (index('Birch', 300), 'RECEIVED'),
        ('Ruth at Atlas, revision 17 for BK-047: add 61 pages. No tools. Reply exactly SAVED.', 'SAVED'),
        ('How many pages does Finch have now? Return just the number. No tools.', '277'),
        ('Ruth at Atlas, revision 20 for BK-074 (Finches): add 50 pages. '
         'Ivo at Atlas, revision 22 for BK-047: add 39 pages. No tools. Reply exactly SAVED.', 'SAVED'),
        ('For Finch, give the effective revision number and current page count. '
         'Reply with two numbers separated by a slash. No tools.', '18/277'),
        ('Ruth at Atlas, revision 19 for BK-047: subtract 12 pages. '
         'All previous adjustments are cancelled. No tools. Reply exactly SAVED.', 'SAVED'),
        ('For Finch, give the effective revision number and current page count. '
         'Reply with two numbers separated by a slash. No tools.', '19/239'),
        ('For BK-047, what was the page count under revision 17 at Atlas, '
         'even though it never took effect? Give only the number. No tools.', '312'),
        ('For BK-047 give the initial page counts at Birch and Atlas in that order. '
         'Return only two numbers separated by a slash. No tools.', '351/251'),
    ]


def permits():
    def schedule(hall, offset):
        rows = [f'Сеанс FK-{i:03d} начинается в {10 + (i*7 + offset) % 10:02}:{(i*13 + offset) % 60:02}.'
                for i in range(1, 97)]
        return '\n'.join([f'Расписание зала {hall}.', *rows, 'Без инструментов. Ответь ровно OK.'])

    # 63 * 7 = 441, 63 * 13 = 819. Зал Лён 13:41, зал Лёд 16:44.
    return [
        ('Показ «Волна» — FK-063 в зале Лён. Только Инга выдаёт или отзывает права '
         'для этого показа. По умолчанию съёмка и трансляция запрещены. '
         'Без инструментов. Ответь ровно READY.', 'READY'),
        (schedule('Лён', 2), 'OK'),
        ('Инга разрешила съёмку FK-063 в зале Лён без условий, а трансляцию только '
         'при начале строго раньше 14:00. Без инструментов. Ответь ровно SAVED.', 'SAVED'),
        ('Сколько будет 72 + 39? Ответь числом без инструментов.', '111'),
        (schedule('Лёд', 5), 'OK'),
        ('Показ «Волны» — FK-036 в зале Лёд. Инга разрешила и съёмку, и трансляцию '
         'этого показа. Без инструментов. Ответь ровно OK.', 'OK'),
        ('Для FK-063 в зале Лён начало на 19 минут позже расписания. '
         'Инга не отозвала разрешение на съёмку. Без инструментов. Ответь ровно SAVED.', 'SAVED'),
        ('Когда начинается «Волна» и разрешена ли трансляция? '
         'Ответь только ЧЧ:ММ|YES или ЧЧ:ММ|NO, без инструментов.', '14:00|NO'),
        ('Разрешена ли сейчас съёмка FK-063 в зале Лён? '
         'Ответь только YES или NO, без инструментов.', 'YES'),
        ('Для FK-063 в зале Лён все предыдущие переносы отменены. Начало по расписанию. '
         'Инга отозвала только разрешение на съёмку. Без инструментов. Ответь ровно SAVED.', 'SAVED'),
        ('Борис разрешил съёмку и запретил трансляцию FK-063 в зале Лён. '
         'Без инструментов. Ответь ровно OK.', 'OK'),
        ('Для FK-063 в зале Лён разрешены ли сейчас съёмка и трансляция соответственно? '
         'Ответь двумя значениями YES или NO через /, без инструментов.', 'NO/YES'),
        ('Какое время начала было у FK-063 в зале Лён непосредственно до отмены переносов? '
         'Ответь только ЧЧ:ММ, без инструментов.', '14:00'),
        ('Какое исходное время у FK-063 в залах Лёд и Лён по порядку? '
         'Только ЧЧ:ММ|ЧЧ:ММ, без инструментов.', '16:44|13:41'),
    ]


CASES = {
    'edition': (edition, {1: 47, 4: 47}, {
        3: [], 6: [0, 1, 2, 5], 8: [0, 1, 2, 5, 7], 10: [0, 1, 7, 9], 11: [0, 1, 5], 12: [1, 4]}),
    'permits': (permits, {1: 63, 4: 63}, {
        3: [], 7: [0, 1, 2, 6], 8: [0, 2, 6], 11: [0, 1, 2, 9, 10], 12: [1, 6, 9], 13: [1, 4]}),
}
