# Иголки справки — prod (2026-12-05 18:50:45)

Сервер рабочий сервер (LAN) (версия 0.0.34-m8.9.1, признак preprocess: True); набор `eval/helper-needles.toml` (48 иголок, есть на сервере 48); режимы search, prompt, deep; повторов deep 2. Только числа и id — тексты памяти в частном каталоге прогона.

## Выдача поиска (`POST /search`, top_k 20)

| hit@1 | hit@3 | hit@5 | hit@10 | hit@20 | MRR@20 | expect∪also @5 | устаревшая выше |
|---|---|---|---|---|---|---|---|
| 34/48 (71 %) | 42/48 (88 %) | 46/48 (96 %) | 48/48 (100 %) | 48/48 (100 %) | 0.814 | 46/48 (96 %) | 1 |

## Обычные подсказки к запросу (`/recall prompt`)

| запись в подсказках | expect∪also | иголка дословно | тишина | токены p50/p95 | сбор, мс p50/p95 |
|---|---|---|---|---|---|
| 38/48 (79 %) | 38/48 (79 %) | 23/48 (48 %) | 0/48 (0 %) | 321/408 | 86.63/118.14 |

## Справка препроцессинга (`/recall deep`)

Не действует на этом сервере: off 1 — deep: off (preprocess off: off). Мерки справки — прогоном на сервере с включённым препроцессингом.

## Разрезы

| разрез | n | поиск hit@5 | подсказки | справка |
|---|---|---|---|---|
| kind=identifier | 10 | 10 | 10 · дословно 5 | 0/0 |
| kind=question | 21 | 20 | 16 · дословно 13 | 0/0 |
| kind=task | 17 | 16 | 12 · дословно 5 | 0/1 |
| record=decision | 6 | 6 | 6 · дословно 6 | 0/0 |
| record=discovery | 1 | 1 | 0 · дословно 0 | 0/0 |
| record=experiment | 2 | 1 | 1 · дословно 1 | 0/0 |
| record=failure | 3 | 3 | 3 · дословно 1 | 0/0 |
| record=gotcha | 28 | 28 | 27 · дословно 15 | 0/0 |
| record=note | 5 | 5 | 0 · дословно 0 | 0/1 |
| record=rule | 3 | 2 | 1 · дословно 0 | 0/0 |

## По иголкам

| id | вид | запись | есть | поиск | подсказки | справка: итог · место · дословно · потеря (по повторам) |
|---|---|---|---|---|---|---|
| n01 | task | note | да | 4 | — | off·—·нет·не действует (off) |
| n02 | task | note | да | 2 | — | — |
| n03 | task | rule | да | 1 | 1 | — |
| n04 | task | rule | да | 4 | — | — |
| n05 | task | rule | да | 8 | — | — |
| n06 | question | note | да | 2 | — | — |
| n07 | question | note | да | 1 | — | — |
| n08 | question | note | да | 2 | — | — |
| n09 | identifier | gotcha | да | 1 | 1 | — |
| n10 | task | gotcha | да | 1 | 1 | — |
| n11 | task | gotcha | да | 1 | 1 | — |
| n12 | question | gotcha | да | 1 | 1 | — |
| n13 | question | gotcha | да | 1 | 1 | — |
| n14 | question | gotcha | да | 1 | 1 | — |
| n15 | identifier | gotcha | да | 1 | 1 | — |
| n16 | task | gotcha | да | 5 | — | — |
| n17 | question | gotcha | да | 2 | 2 | — |
| n18 | question | gotcha | да | 2 | 2 | — |
| n19 | task | gotcha | да | 2 | 2 | — |
| n20 | identifier | gotcha | да | 1 | 1 | — |
| n21 | identifier | gotcha | да | 1 | 1 | — |
| n22 | question | gotcha | да | 1 | 1 | — |
| n23 | identifier | gotcha | да | 1 | 1 | — |
| n24 | task | gotcha | да | 1 | 1 | — |
| n25 | task | gotcha | да | 1 | 1 | — |
| n26 | identifier | gotcha | да | 1 | 1 | — |
| n27 | task | gotcha | да | 1 | 1 | — |
| n28 | task | gotcha | да | 4 | 4 | — |
| n29 | question | failure | да | 1 | 1 | — |
| n30 | identifier | failure | да | 1 | 1 | — |
| n31 | question | failure | да | 1 | 1 | — |
| n32 | question | decision | да | 1 | 1 | — |
| n33 | question | decision | да | 1 | 1 | — |
| n34 | question | decision | да | 1 | 1 | — |
| n35 | question | decision | да | 1 | 2 | — |
| n36 | question | decision | да | 3 | 3 | — |
| n37 | question | discovery | да | 2 | — | — |
| n38 | question | experiment | да | 1 | 1 | — |
| n39 | task | gotcha | да | 1 | 1 | — |
| n40 | identifier | gotcha | да | 1 | 1 | — |
| n41 | task | gotcha | да | 1 | 1 | — |
| n42 | task | gotcha | да | 1 | 2 | — |
| n43 | identifier | gotcha | да | 1 | 1 | — |
| n44 | question | gotcha | да | 1 | 1 | — |
| n45 | task | gotcha | да | 1 | 1 | — |
| n46 | identifier | gotcha | да | 1 | 1 | — |
| n47 | question | decision | да | 1 | 1 | — |
| n48 | question | experiment | да | 7 | — | — |
