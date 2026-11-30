//! Полнотекстовый поиск по чанкам (§9.2 ТЗ, канал (b)): FTS5 без моделей.
//!
//! - Канал A — `chunks_fts` (unicode61, `bm25` с весами колонок text 1.0,
//!   heading_path 0.5, context_prefix 0.3), top 50. Сначала строгий запрос
//!   (все слова), при пустой выдаче — ослабленный (любое слово). Префиксный
//!   поиск (`"слово"*`) — только для слов от 3 символов: префикс из 1–2 букв
//!   раскрывается в тысячи термов и стоит секунды.
//! - Канал B — `chunks_fts_tri` (trigram), top 20: подстроки-идентификаторы
//!   запроса (токен ≥ 3 символов с `_ . / - :` или цифрами) через OR; если
//!   идентификаторов нет — вся фраза, и только когда канал A ничего не нашёл.
//! - Слияние weighted RRF (k = 60, веса 1.0 и 0.7), не больше 3 чанков на узел, top_k.
//! - В FTS лежат листы (`chunk`) и L1 заметки (`note`, §8.2; L1 секций — только для
//!   векторов). L1 заметки попадает в выдачу, только если ни один лист узла не найден:
//!   он повторяет предложения листов, но находит заметку по словам из разных листов.
//!
//! - Канал `alias` (M4.5) — тот же FTS по запросу, где слова, совпавшие с именами и псевдонимами
//!   терминов словаря, заменены группами `("слово"* OR "имя"* OR "псевдоним"*)` ([`AliasGroup`],
//!   строит сервер); строгий запрос, затем ослабленный, как у основного канала. Псевдоним короче
//!   3 символов ищется только точным словом, без `*`. Без групп канал не строится.
//! - **Даты** (M7.5 §8.4, [`query_dates`]): `ДД.ММ.ГГГГ`, `Д.М.ГГГГ` и `ГГГГ-ММ-ДД` запроса (с
//!   проверкой календаря, до [`DATES_MAX`]) — расширение запроса без переиндексации, как группы
//!   `alias`: три слова даты в строгом и ослабленном запросе (и в `alias`) заменяются группой фраз
//!   `("2021 03 15" OR "15 03 2021" OR "15 3 2021")` — FTS5 `unicode61` режет дату по точкам и
//!   дефисам на три слова, и фраза находит её в любой из форм, но не те же числа вразброс; группа —
//!   одна часть запроса (запрос из одной даты — без ослабленного). Trigram — каждая форма с её
//!   разделителями альтернативой идентификатора, подсветка ([`query_needles`]) — все формы. Запрос
//!   без даты — побайтово прежний; [`sanitize_fts`] (Vault) дат не знает.
//!
//! Для гибридного поиска (M2) каналы отдаются раздельно — [`search_fts_channels`]: их
//! сливает `zam-search` вместе с векторным каналом и весами из конфигурации; там же
//! правило «сводка → лучший лист». [`live_chunks`] — метаданные и текст векторных хитов
//! с проверкой по SQLite (живой узел, не исключён, в области); [`live_folders`] — то же для
//! точек папок (канал папок M3, §8.3).
//!
//! С M3 цель чанка — узел или запись журнала (`entries`, [`FtsHit::entry`]). Фильтр видов
//! и статусов ([`TargetFilter`]) действует в обоих каналах и в [`live_chunks`]: виды —
//! `note` (заметки) и виды записей, статусы — только у insight (записи без статуса проходят
//! всегда). У записей нет пути: при `path_prefix` они не выдаются.
//!
//! С M5 (задача 6) цель чанка вложения — документ ([`TargetKind::Attachment`],
//! `attachment_docs.id`),
//! поля файла и `locator` — в [`FtsHit::attachment`]. Вид `attachment` фильтра целей пропускает
//! чанки живых документов (`attachment_docs.deleted_at IS NULL`) живых узлов-владельцев в
//! пространствах области; путь, `area`, `certainty` и ссылки на файлы — узла-владельца на момент
//! поиска (наследование: правка заметки сразу меняет выдачу её вложений без переизвлечения).
//! Решения (`decided_by`) вложениями не бывают. Листы, соседи и замена сводок — только `chunk`.
//!
//! Выборка двухшаговая в одной читающей транзакции: каналы отбирают только
//! `rowid` и узел (глобальный top с запасом из индекса FTS, затем фильтр области;
//! если в области осталось мало — точный запрос с фильтром), текст, метаданные
//! и `snippet()` читаются лишь для итоговых top_k. Фильтр области (пространства,
//! префикс пути, живые узлы) действует до отсечения top-N канала.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use jiff::Timestamp;
use rusqlite::{Connection, OptionalExtension, ToSql, params, params_from_iter};
use zam_core::text::is_stop_word;
use zam_core::{Id, TargetKind, TargetRef};

use crate::time::ts_at;
use crate::{Db, StoreError};

/// Маркеры подсветки в `snippet` (Private Use Area: в тексте заметок не встречаются,
/// клиент заменяет их на свою разметку).
pub const MARK_START: char = '\u{E000}';
pub const MARK_END: char = '\u{E001}';

/// Предел длины запроса в символах.
pub const QUERY_MAX_CHARS: usize = 512;

/// Константа RRF.
const RRF_K: f64 = 60.0;
/// Вес канала bm25 (unicode61).
const W_BM25: f64 = 1.0;
/// Вес канала trigram.
const W_TRIGRAM: f64 = 0.7;
/// Кандидатов из канала bm25.
const BM25_LIMIT: i64 = 50;
/// Кандидатов из канала trigram.
const TRIGRAM_LIMIT: i64 = 20;
/// Во сколько раз больше кандидатов канала отбирается до фильтра области.
const OVERSAMPLE: i64 = 8;
/// Не больше чанков с одного узла (§9.2 п.6).
const PER_NODE_CAP: usize = 3;
/// Предел `top_k`.
const TOP_K_MAX: usize = 100;
/// Слов в запросе FTS: остальные отбрасываются, чтобы стоимость запроса была ограничена.
const MAX_TERMS: usize = 32;
/// Минимальная длина (в символах) слова для префиксного поиска и подстроки trigram.
const MIN_PREFIX_CHARS: usize = 3;
/// Токенов в сниппете канала bm25.
const SNIPPET_TOKENS: i64 = 16;
/// Длина сниппета trigram-хита в символах (без многоточий).
const SNIPPET_CHARS: usize = 160;

/// Виды, статусы и область целей поиска. По умолчанию — всё: заметки, записи всех видов,
/// любые статусы и области.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TargetFilter {
    /// `note` (заметки), `attachment` (фрагменты вложений, M5) и виды записей (`insight`,
    /// `changelog`, `release`, …); пусто — все. `folder` чанков не находит.
    pub kinds: Vec<String>,
    /// Разрешённые статусы записей всех видов; пусто — любые. Записи без статуса и узлы проходят.
    pub statuses: Vec<String>,
    /// Строгий фильтр области (`scope.area`, §9.1): только узлы и записи с `area`, равной
    /// значению; `None` — любые (и без области).
    pub area: Option<String>,
    /// Разрешённые `certainty` (`filters.certainty`, §7.5); пусто — любые (и без статуса).
    /// Непустой список пропускает только заметки и записи с этими статусами.
    pub certainty: Vec<String>,
    /// `human` | `agent` (`filters.decided_by`, M4.5): только решения (`insight` с
    /// `data.kind = decision`) с таким `data.decision.decided_by`; без поля — по автору записи.
    /// `None` — без фильтра.
    pub decided_by: Option<String>,
    /// Нормализованный путь файла (`filters.file`, M4.5 §6.3): только заметки и записи со
    /// ссылкой на него (`file_refs`, точное совпадение). `None` — без фильтра.
    pub file: Option<String>,
    /// Виды insight (`filters.insight_kinds`, §9.1): insight проходят, только если `data.kind`
    /// из списка; записи других видов и заметки фильтр не трогает. Пусто — любые.
    pub insight_kinds: Vec<String>,
    /// Только записи с этими id (второй проход подсказки-идей, ревью задачи 7 M5.7); заметки и
    /// вложения при непустом списке не проходят. Пусто — без фильтра. В REST-поиск не выводится.
    pub entry_ids: Vec<Id>,
}

/// Виды записей журналов в поиске по умолчанию (с M4.5 — `term`, `task`, `question`).
const ENTRY_KINDS: [&str; 6] = [
    "changelog",
    "release",
    "insight",
    "term",
    "task",
    "question",
];
/// Отчёт (M5.5) — только по явному виду в `kinds` (поиск WebUI): пустой список видов его не
/// включает, агенту отчёты не выдаются (спецификация M5.5 §7; вид в фильтре токена отсекает
/// сервер).
const REPORT_KIND: &str = "report";
/// Идея (M5.7 §4) — тоже только по явному виду в `kinds`: пустой список видов её не включает,
/// поэтому поиски без видов (подсказки `/recall`) идей не получают.
const IDEA_KIND: &str = "idea";

/// Параметры SQL фильтра целей.
struct TargetArgs {
    /// Узлы проходят.
    notes: bool,
    /// Чанки вложений проходят.
    attachments: bool,
    /// JSON-массив разрешённых видов записей.
    kinds: String,
    /// JSON-массив разрешённых статусов или `None` (любые).
    statuses: Option<String>,
    /// Область или `None` (любые).
    area: Option<String>,
    /// JSON-массив разрешённых `certainty` или `None` (любые).
    certainty: Option<String>,
    /// `human` / `agent` или `None` (любые).
    decided_by: Option<String>,
    /// Путь ссылки на файл или `None` (любые).
    file: Option<String>,
    /// JSON-массив видов insight или `None` (любые).
    insight_kinds: Option<String>,
    /// JSON-массив id записей или `None` (любые).
    entry_ids: Option<String>,
}

impl TargetFilter {
    fn args(&self) -> TargetArgs {
        let all = self.kinds.is_empty();
        let kinds: Vec<&str> = ENTRY_KINDS
            .into_iter()
            .filter(|k| all || self.kinds.iter().any(|x| x == k))
            .chain(
                [REPORT_KIND, IDEA_KIND]
                    .into_iter()
                    .filter(|x| self.kinds.iter().any(|k| k == x)),
            )
            .collect();
        TargetArgs {
            notes: all || self.kinds.iter().any(|k| k == "note"),
            attachments: all || self.kinds.iter().any(|k| k == "attachment"),
            kinds: serde_json::Value::from(kinds).to_string(),
            statuses: (!self.statuses.is_empty())
                .then(|| serde_json::Value::from(self.statuses.clone()).to_string()),
            area: self.area.clone(),
            certainty: (!self.certainty.is_empty())
                .then(|| serde_json::Value::from(self.certainty.clone()).to_string()),
            decided_by: self.decided_by.clone(),
            file: self.file.clone(),
            insight_kinds: (!self.insight_kinds.is_empty())
                .then(|| serde_json::Value::from(self.insight_kinds.clone()).to_string()),
            entry_ids: (!self.entry_ids.is_empty()).then(|| {
                let ids: Vec<String> = self.entry_ids.iter().map(Id::to_string).collect();
                serde_json::Value::from(ids).to_string()
            }),
        }
    }
}

/// Запрос полнотекстового поиска.
#[derive(Debug, Clone)]
pub struct FtsQuery {
    /// Текст запроса как прислан, до 512 символов: синтаксис FTS5 в нём не действует.
    pub text: String,
    /// Разрешённые пространства; пусто → `BadInput`.
    pub space_ids: Vec<Id>,
    /// Префикс пути: сам узел `prefix` и всё под `prefix/`. Регистр учитывается.
    pub path_prefix: Option<String>,
    /// Размер выдачи, 1..=100.
    pub top_k: usize,
    /// Виды и статусы целей.
    pub targets: TargetFilter,
    /// Расширение запроса словарём (канал `alias`, только [`search_fts_channels`]); пусто —
    /// канал не строится.
    pub alias_groups: Vec<AliasGroup>,
    /// Без служебных слов в запросах `bm25` (строгом и ослабленном) и `alias` ([`fts_terms`],
    /// M7.5 §8.1, ключ сервера `search.fts_stop_words = false`); `false` — как 0.0.17. Trigram и
    /// подсветка — без изменений.
    pub drop_stop_words: bool,
}

/// Облегчение [`search_fts_channels_light`] для выдачи с малым `top_k` (M6 §16, задача 16:
/// подсказки-идеи к `prompt`). Обычный поиск им не пользуется.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LightSearch {
    /// Кандидатов канала, не больше (и не больше обычных пределов канала: 50 у `bm25` и `alias`,
    /// 20 у `trigram`; не меньше 1).
    pub channel_depth: usize,
    /// Строить ли сниппеты; `false` — [`FtsHit::snippet`] пуст (ни `snippet()` FTS5, ни фрагмента
    /// по подстрокам).
    pub snippets: bool,
    /// Канал `bm25` сразу по ослабленному запросу (любое слово), без строгого (M6.5 §7: похожие
    /// пакета разбора идей). Запрос — текст самой записи: строгий (все слова) находил бы её одну,
    /// и до ослабленного дело не доходило бы.
    pub any_terms: bool,
}

/// Группа расширения запроса: слова запроса `start..start + len` ([`query_terms`]) заменяются
/// на «слово OR `with`» (M4.5, спецификация §2.2 п. 1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AliasGroup {
    /// Индекс первого заменяемого слова в [`query_terms`].
    pub start: usize,
    /// Сколько подряд идущих слов заменяет группа (многословное имя — несколько).
    pub len: usize,
    /// Имена и псевдонимы термина (в исходной записи; многословные ищутся фразой).
    pub with: Vec<String>,
}

/// Поля чанка вложения в хите поиска (M5, задача 6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachmentHit {
    /// Документ вложения (`attachment_docs.id`) — он же [`FtsHit::target`].
    pub id: Id,
    /// Узел-владелец (его путь — [`FtsHit::path`]).
    pub node_id: Id,
    pub filename: String,
    pub blob_sha256: String,
    /// Адрес фрагмента в документе (`page:12`, `sheet:Итоги!A1:F40`, `slide:3`, `para:40`).
    pub locator: Option<String>,
    /// Номер листа в документе — только у листа с секретом в имени (карточка показывает его
    /// `sheet:#N`); заполняет сервер после выборки (задача 7 M5, раунд правок 2).
    pub sheet_no: Option<u32>,
}

/// Найденный чанк (FTS или — через [`live_chunks`] — векторный хит).
#[derive(Debug, Clone)]
pub struct FtsHit {
    pub chunk_id: String,
    /// Цель чанка: узел, запись журнала или документ вложения.
    pub target: TargetRef,
    pub space_id: Id,
    /// Путь узла (у вложения — узла-владельца); у записи пуст.
    pub path: String,
    pub heading_path: String,
    /// `chunk` / `section` / `note` / `attachment`.
    pub level: String,
    /// Ревизия, по которой построен чанк.
    pub rev: i64,
    /// Токенов в тексте чанка (счётчик чанкера).
    pub token_count: i64,
    /// [`search_fts`] — слитый RRF-балл, [`search_fts_channels`] — `1/место` в канале,
    /// [`live_chunks`] — 0. Больше — лучше.
    pub score: f64,
    /// [`search_fts_channels`] — сырой балл `bm25()` канала, в списке которого лежит хит
    /// (у чанка, найденного обоими каналами, в каждом списке свой): меньше — лучше. По нему
    /// сервер сливает каналы нескольких баз. [`search_fts`] и [`live_chunks`] — 0.
    pub raw_score: f64,
    pub updated_at: Timestamp,
    /// Фрагмент с совпадениями между [`MARK_START`] и [`MARK_END`].
    pub snippet: String,
    /// Полный текст чанка (обрезку под бюджет делает сервер).
    pub text: String,
    /// `nodes.index_state` узла: `indexed` — его чанки есть в векторном индексе; `pending`,
    /// `failed`, `excluded` — нет (гибрид не понижает такие хиты ослабленного bm25).
    /// У записи — `entries.index_state`.
    pub index_state: String,
    /// Поля записи журнала; `None` — чанк заметки.
    pub entry: Option<EntryHit>,
    /// Область узла или записи (`nodes.area` / `entries.area`).
    pub area: Option<String>,
    /// `certainty` узла или записи (`nodes.certainty` / `entries.certainty`, §7.5).
    pub certainty: Option<String>,
    /// `nodes.verified_at` заметки (M4.5 §7); у записи и вложения — `None`.
    pub verified_at: Option<String>,
    /// Поля вложения; `None` — чанк заметки или записи.
    pub attachment: Option<AttachmentHit>,
}

/// Поля записи журнала в хите поиска.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryHit {
    /// `insight` / `changelog` / `release`.
    pub kind: String,
    pub status: Option<String>,
    /// `data.kind` записи (вид инсайта, вид изменения changelog).
    pub insight_kind: Option<String>,
    pub certainty: Option<String>,
    pub title: String,
    /// Время создания записи (карточка отчёта WebUI, M5.5).
    pub created_at: Timestamp,
}

/// Цель чанка по `chunks.node_id` / `chunks.entry_id` / `chunks.attachment_id`: у чанка
/// вложения `node_id` — узел-владелец, цель — документ.
fn chunk_target(
    node: Option<Id>,
    entry: Option<Id>,
    attachment: Option<Id>,
) -> rusqlite::Result<TargetRef> {
    match (node, entry, attachment) {
        (Some(_), None, Some(id)) => Ok(TargetRef {
            kind: TargetKind::Attachment,
            id,
        }),
        (Some(id), None, None) => Ok(TargetRef {
            kind: TargetKind::Node,
            id,
        }),
        (None, Some(id), None) => Ok(TargetRef {
            kind: TargetKind::Entry,
            id,
        }),
        _ => Err(rusqlite::Error::FromSqlConversionFailure(
            1,
            rusqlite::types::Type::Text,
            "у чанка нет ровно одной цели (node_id / entry_id / attachment_id)".into(),
        )),
    }
}

/// Соединение чанка `c` с его узлом `n` (у вложения — владельцем), записью `e` и документом
/// вложения `ad`. LEFT JOIN, как и CROSS JOIN, фиксирует порядок: сначала чанки, затем цель по
/// первичному ключу.
const TARGET_JOIN: &str = "LEFT JOIN nodes n ON n.id = c.node_id
     LEFT JOIN entries e ON e.id = c.entry_id
     LEFT JOIN attachment_docs ad ON ad.id = c.attachment_id";

/// Колонки хита для [`hit_row`] (после [`TARGET_JOIN`]). У вложения время — привязки документа
/// (`attachment_docs.created_at`: правка заметки текст файла не меняет), без `verified_at`.
/// `index_state` вложения — документа (своего столбца нет): `indexed` — извлечён и заданий точек
/// в очереди нет, `pending` — ждёт извлечения или точек, `failed` — задание неудачно, `excluded` —
/// заметка `index: false`. Иначе фрагмент без точек понижался бы ослабленным bm25 как видимый
/// вектору (задача 6 M5, раунд 1).
const HIT_COLS: &str = "c.id, c.node_id, c.entry_id, coalesce(n.space_id, e.space_id),
    coalesce(n.path, ''), c.heading_path, c.rev,
    coalesce(ad.created_at, n.updated_at, e.updated_at), c.text,
    c.level, c.token_count,
    CASE WHEN c.attachment_id IS NULL THEN coalesce(n.index_state, e.index_state)
         WHEN n.index_state = 'excluded' THEN 'excluded'
         WHEN EXISTS (SELECT 1 FROM index_jobs j WHERE j.target_kind = 'attachment'
                      AND j.target_id = ad.id AND j.state = 'failed') THEN 'failed'
         WHEN ad.extract_state = 'done' AND NOT EXISTS (SELECT 1 FROM index_jobs j
                      WHERE j.target_kind = 'attachment' AND j.target_id = ad.id
                        AND j.state IN ('queued', 'running')) THEN 'indexed'
         ELSE 'pending' END,
    e.kind, e.status,
    CASE WHEN json_type(e.data, '$.kind') = 'text' THEN json_extract(e.data, '$.kind') END,
    e.certainty, e.title, coalesce(n.area, e.area), coalesce(n.certainty, e.certainty),
    CASE WHEN c.attachment_id IS NULL THEN n.verified_at END,
    c.attachment_id, ad.filename, ad.blob_sha256, c.locator, e.created_at";

/// Хит по колонкам [`HIT_COLS`], начиная с колонки `o`.
fn hit_row(r: &rusqlite::Row, o: usize) -> rusqlite::Result<FtsHit> {
    let target = chunk_target(r.get(o + 1)?, r.get(o + 2)?, r.get(o + 20)?)?;
    let (entry, attachment) = match target.kind {
        TargetKind::Node => (None, None),
        TargetKind::Entry => (
            Some(EntryHit {
                kind: r.get(o + 12)?,
                status: r.get(o + 13)?,
                insight_kind: r.get(o + 14)?,
                certainty: r.get(o + 15)?,
                title: r.get(o + 16)?,
                created_at: ts_at(r, o + 24)?,
            }),
            None,
        ),
        TargetKind::Attachment => (
            None,
            Some(AttachmentHit {
                id: target.id,
                node_id: r.get(o + 1)?,
                filename: r.get(o + 21)?,
                blob_sha256: r.get(o + 22)?,
                locator: r.get(o + 23)?,
                sheet_no: None,
            }),
        ),
    };
    Ok(FtsHit {
        chunk_id: r.get(o)?,
        target,
        space_id: r.get(o + 3)?,
        path: r.get(o + 4)?,
        heading_path: r.get(o + 5)?,
        level: r.get(o + 9)?,
        rev: r.get(o + 6)?,
        token_count: r.get(o + 10)?,
        score: 0.0,
        raw_score: 0.0,
        updated_at: ts_at(r, o + 7)?,
        snippet: String::new(),
        text: r.get(o + 8)?,
        index_state: r.get(o + 11)?,
        entry,
        area: r.get(o + 17)?,
        certainty: r.get(o + 18)?,
        verified_at: r.get(o + 19)?,
        attachment,
    })
}

/// Слова запроса: всё, что не буква и не цифра (Unicode), — разделитель.
pub fn query_terms(query: &str) -> Vec<&str> {
    terms(query)
}

/// Дат в запросе, не больше (M7.5 §8.4 п. 2): остальные — слова, как раньше.
pub const DATES_MAX: usize = 4;

/// Дата запроса (M7.5 §8.4): `ДД.ММ.ГГГГ`, `Д.М.ГГГГ` или `ГГГГ-ММ-ДД` с проверкой календаря.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QueryDate {
    pub year: i16,
    pub month: i8,
    pub day: i8,
    /// Номер первого из трёх слов даты среди всех слов запроса (`words`, без предела 32).
    word: usize,
}

impl QueryDate {
    /// Фразы FTS5 даты (слова через пробел): ISO `ГГГГ ММ ДД`, `ДД ММ ГГГГ` и без ведущих нулей
    /// `Д М ГГГГ` — если отличается.
    pub fn phrases(&self) -> Vec<String> {
        let (y, m, d) = (self.year, self.month, self.day);
        let mut out = vec![
            format!("{y:04} {m:02} {d:02}"),
            format!("{d:02} {m:02} {y:04}"),
        ];
        let short = format!("{d} {m} {y:04}");
        if !out.contains(&short) {
            out.push(short);
        }
        out
    }

    /// Те же формы с разделителями (trigram и подсветка): `ГГГГ-ММ-ДД`, `ДД.ММ.ГГГГ`, `Д.М.ГГГГ`
    /// (если отличается).
    pub fn literals(&self) -> Vec<String> {
        let (y, m, d) = (self.year, self.month, self.day);
        let mut out = vec![
            format!("{y:04}-{m:02}-{d:02}"),
            format!("{d:02}.{m:02}.{y:04}"),
        ];
        let short = format!("{d}.{m}.{y:04}");
        if !out.contains(&short) {
            out.push(short);
        }
        out
    }

    /// Группа FTS5 даты: `("2021 03 15" OR "15 03 2021" OR "15 3 2021")`.
    fn group(&self) -> String {
        let alts: Vec<String> = self.phrases().iter().map(|p| quote(p)).collect();
        format!("({})", alts.join(" OR "))
    }
}

/// Дата из одного токена (`15.03.2021`, `5.3.2021`, `2021-03-15`): цифры ASCII, у точек — день и
/// месяц из 1–2 цифр, у ISO — ровно 2; год — 4 цифры; дата календаря (`jiff`: `31.02.2021` — не
/// дата). `/` и двузначный год не распознаются: порядок дня и месяца неоднозначен.
fn parse_date(tok: &str) -> Option<(i16, i8, i8)> {
    let num = |s: &str, lens: std::ops::RangeInclusive<usize>| -> Option<i16> {
        (lens.contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit()))
            .then(|| s.parse().ok())
            .flatten()
    };
    let (y, m, d) = if let [y, m, d] = tok.split('-').collect::<Vec<_>>()[..] {
        (num(y, 4..=4)?, num(m, 2..=2)?, num(d, 2..=2)?)
    } else if let [d, m, y] = tok.split('.').collect::<Vec<_>>()[..] {
        (num(y, 4..=4)?, num(m, 1..=2)?, num(d, 1..=2)?)
    } else {
        return None;
    };
    let (m, d) = (i8::try_from(m).ok()?, i8::try_from(d).ok()?);
    jiff::civil::Date::new(y, m, d).ok()?;
    Some((y, m, d))
}

/// Байтовое начало каждого слова `words(query)` (тот же порядок).
fn word_starts(query: &str) -> Vec<usize> {
    let mut out = Vec::new();
    let mut prev = false;
    for (i, ch) in query.char_indices() {
        let w = ch.is_alphanumeric();
        if w && !prev {
            out.push(i);
        }
        prev = w;
    }
    out
}

/// Даты запроса (M7.5 §8.4 п. 1), не больше [`DATES_MAX`], по порядку: токены через пробелы без
/// обрамляющей пунктуации (`(15.03.2021),` — дата), целиком — дата [`parse_date`]. У даты три
/// слова подряд (`15`, `03`, `2021`), номер первого — среди всех слов запроса.
pub fn query_dates(query: &str) -> Vec<QueryDate> {
    let mut out = Vec::new();
    let mut starts: Option<Vec<usize>> = None;
    for tok in query.split(char::is_whitespace) {
        let core = tok.trim_matches(|c: char| !c.is_alphanumeric());
        if core.len() < 8 {
            continue;
        }
        let Some((year, month, day)) = parse_date(core) else {
            continue;
        };
        // смещение токена в запросе: `core` — срез `query`
        let at = core.as_ptr() as usize - query.as_ptr() as usize;
        let starts = starts.get_or_insert_with(|| word_starts(query));
        let Ok(word) = starts.binary_search(&at) else {
            continue;
        };
        out.push(QueryDate {
            year,
            month,
            day,
            word,
        });
        if out.len() == DATES_MAX {
            break;
        }
    }
    out
}

fn terms(query: &str) -> Vec<&str> {
    words(query).take(MAX_TERMS).collect()
}

fn words(query: &str) -> impl Iterator<Item = &str> {
    query
        .split(|ch: char| !ch.is_alphanumeric())
        .filter(|t| !t.is_empty())
}

/// Служебное слово запроса ([`is_stop_word`] без учёта регистра: «Как», «THE»).
fn stop_word(w: &str) -> bool {
    is_stop_word(&w.to_lowercase())
}

/// Выпадают ли служебные слова из запроса `query` при флаге `drop_stop`: только если в нём есть
/// другое слово — запрос из одних служебных слов ищется целиком.
fn drops_stop_words(query: &str, drop_stop: bool) -> bool {
    drop_stop && words(query).any(|w| !stop_word(w))
}

/// Слова запросов FTS `bm25` (строгого и ослабленного) и `alias` (M7.5 §8.1, Н1): при
/// `drop_stop` — без служебных слов ([`zam_core::text::is_stop_word`], без учёта регистра), если
/// в запросе остаётся другое слово; не больше 32 слов. `drop_stop = false` — [`query_terms`]
/// (как 0.0.17). Trigram, вектор и подсветка берут слова без этого правила.
pub fn fts_terms(query: &str, drop_stop: bool) -> Vec<&str> {
    if drops_stop_words(query, drop_stop) {
        words(query)
            .filter(|w| !stop_word(w))
            .take(MAX_TERMS)
            .collect()
    } else {
        terms(query)
    }
}

/// Подстроки запроса для подсветки сниппета у хита без FTS-сниппета (векторный канал,
/// замена сводки листом): идентификаторы, затем слова от 3 символов, без повторов. За
/// идентификатором-датой (M7.5 §8.4) — её остальные формы ([`QueryDate::literals`]).
pub fn query_needles(query: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let words = terms(query)
        .into_iter()
        .filter(|t| t.chars().count() >= MIN_PREFIX_CHARS);
    let mut push = |t: &str| {
        if !out.iter().any(|o| o == t) {
            out.push(t.to_string());
        }
    };
    for t in identifiers(query).into_iter().chain(words) {
        push(t);
        for lit in date_literals(t) {
            push(&lit);
        }
    }
    out
}

/// Формы даты с разделителями ([`QueryDate::literals`]), если токен `t` — дата; иначе пусто.
fn date_literals(t: &str) -> Vec<String> {
    parse_date(t).map_or_else(Vec::new, |(year, month, day)| {
        QueryDate {
            year,
            month,
            day,
            word: 0,
        }
        .literals()
    })
}

/// Строка в кавычках FTS5 (кавычки внутри удваиваются): операторы теряют смысл.
fn quote(t: &str) -> String {
    format!("\"{}\"", t.replace('"', "\"\""))
}

/// Слово как терм FTS5: от [`MIN_PREFIX_CHARS`] символов — префиксный (`"слово"*`),
/// короче — точный.
fn quote_term(t: &str) -> String {
    let q = quote(t);
    if t.chars().count() >= MIN_PREFIX_CHARS {
        q + "*"
    } else {
        q
    }
}

/// Безопасный запрос FTS5: каждое слово в кавычках, от 3 символов — с префиксом
/// (`"слово"*`), слова через пробел (неявный AND). Синтаксис FTS5 во входе
/// (`"`, `*`, `AND`, `-`, `:`, `(`, `NEAR`) не действует. `None` — в запросе нет слов.
pub fn sanitize_fts(query: &str) -> Option<String> {
    fts_query(query, " ", false)
}

/// Ослабленный вариант [`sanitize_fts`]: слова через `OR`.
#[cfg(test)]
fn sanitize_fts_any(query: &str) -> Option<String> {
    fts_query(query, " OR ", false)
}

/// Запрос FTS5 из слов [`fts_terms`] через `sep` (`" "` — строгий, `" OR "` — ослабленный).
fn fts_query(query: &str, sep: &str, drop_stop: bool) -> Option<String> {
    let t = fts_terms(query, drop_stop);
    if t.is_empty() {
        return None;
    }
    Some(t.into_iter().map(quote_term).collect::<Vec<_>>().join(sep))
}

/// Части запроса `bm25` с датами (M7.5 §8.4 п. 3): термы FTS5 слов [`fts_terms`] и группа
/// [`QueryDate::group`] вместо трёх слов каждой даты `dates` ([`query_dates`] того же запроса).
/// Предел — те же 32 слова (дата — три); дата, не уместившаяся целиком, и всё после неё — вне
/// запроса. Без дат — [`fts_terms`] как есть.
fn fts_parts(query: &str, drop_stop: bool, dates: &[QueryDate]) -> Vec<String> {
    if dates.is_empty() {
        return fts_terms(query, drop_stop)
            .into_iter()
            .map(quote_term)
            .collect();
    }
    let drop = drops_stop_words(query, drop_stop);
    let mut out = Vec::new();
    let mut used = 0usize;
    let mut skip = 0usize;
    for (i, w) in words(query).enumerate() {
        if skip > 0 {
            skip -= 1;
            continue;
        }
        if let Some(d) = dates.iter().find(|d| d.word == i) {
            if used + 3 > MAX_TERMS {
                break;
            }
            out.push(d.group());
            used += 3;
            skip = 2;
        } else if !(drop && stop_word(w)) {
            out.push(quote_term(w));
            used += 1;
        }
        if used >= MAX_TERMS {
            break;
        }
    }
    out
}

/// [`fts_query`] с датами `dates` ([`fts_parts`]): у строгого запроса с группой даты слова — через
/// `AND` (неявное «И» FTS5 перед скобкой не разбирает); без дат — побайтово [`fts_query`].
fn fts_query_dated(query: &str, sep: &str, drop_stop: bool, dates: &[QueryDate]) -> Option<String> {
    if dates.is_empty() {
        return fts_query(query, sep, drop_stop);
    }
    let parts = fts_parts(query, drop_stop, dates);
    let sep = if sep == " " { " AND " } else { sep };
    (!parts.is_empty()).then(|| parts.join(sep))
}

/// Имя или псевдоним термина как терм FTS5: слова фразой; префикс (`*`) — только если последнее
/// слово не короче [`MIN_PREFIX_CHARS`] символов, иначе точная фраза. `None` — в строке нет слов.
fn phrase_term(s: &str) -> Option<String> {
    let w = terms(s);
    if w.is_empty() {
        return None;
    }
    let q = quote(&w.join(" "));
    // префикс - только на последнем слове фразы и только от 3 символов: «Plan B» не должна
    // раскрываться в префикс из одной буквы
    let last = w.last().map_or(0, |l| l.chars().count());
    Some(if last >= MIN_PREFIX_CHARS { q + "*" } else { q })
}

/// Запрос канала `alias`: слова запроса, группы вместо совпавших слов; `sep` — `" AND "` (все
/// слова; неявное «И» FTS5 перед скобкой не разбирает) или `" OR "` (любое). `None` — в запросе
/// нет слов.
#[cfg(test)]
fn alias_fts(query: &str, groups: &[AliasGroup], sep: &str) -> Option<String> {
    alias_fts_with(query, groups, sep, false, &[])
}

/// [`alias_fts`] с флагом служебных слов ([`fts_terms`]): индексы групп — по словам
/// [`query_terms`] (со служебными), служебное слово вне группы при `drop_stop` выпадает, если в
/// запросе есть другое слово; слова группы остаются — группа — совпавший термин словаря. Три
/// слова даты `dates` (M7.5 §8.4, вне группы словаря — у группы приоритет) — группой
/// [`QueryDate::group`]; без дат — как прежде.
fn alias_fts_with(
    query: &str,
    groups: &[AliasGroup],
    sep: &str,
    drop_stop: bool,
    dates: &[QueryDate],
) -> Option<String> {
    let t = terms(query);
    if t.is_empty() {
        return None;
    }
    let drop = drops_stop_words(query, drop_stop);
    let mut parts: Vec<String> = Vec::with_capacity(t.len());
    let mut i = 0;
    while i < t.len() {
        let group = groups
            .iter()
            .find(|g| g.start == i && g.len >= 1 && i + g.len <= t.len());
        if let Some(g) = group {
            let mut alts: Vec<String> = Vec::new();
            let own = t[i..i + g.len].join(" ");
            for w in std::iter::once(&own).chain(&g.with) {
                if let Some(a) = phrase_term(w)
                    && !alts.iter().any(|x| x.to_lowercase() == a.to_lowercase())
                {
                    alts.push(a);
                }
            }
            parts.push(format!("({})", alts.join(" OR ")));
            i += g.len;
        } else if let Some(d) = dates.iter().find(|d| d.word == i && i + 3 <= t.len()) {
            parts.push(d.group());
            i += 3;
        } else {
            if !(drop && stop_word(t[i])) {
                parts.push(quote_term(t[i]));
            }
            i += 1;
        }
    }
    (!parts.is_empty()).then(|| parts.join(sep))
}

/// Идентификаторы и код в запросе: токены через пробелы без обрамляющей
/// пунктуации, от 3 символов, с `_ . / - :` или цифрами.
fn identifiers(query: &str) -> Vec<&str> {
    query
        .split_whitespace()
        .map(|t| t.trim_matches(|ch: char| !ch.is_alphanumeric() && ch != '_'))
        .filter(|t| {
            t.chars().count() >= MIN_PREFIX_CHARS
                && t.chars()
                    .any(|ch| matches!(ch, '_' | '.' | '/' | '-' | ':') || ch.is_ascii_digit())
        })
        .take(MAX_TERMS)
        .collect()
}

/// Запрос канала trigram и подстроки для сниппета. Идентификаторы — через OR; за
/// идентификатором-датой (M7.5 §8.4 п. 3) — её остальные формы с их разделителями
/// ([`QueryDate::literals`]) альтернативами; без идентификаторов — вся фраза, если `bm25_empty` и
/// в ней не меньше 3 символов (короче trigram не ищет). `None` — канал не запускается.
fn trigram_query(query: &str, bm25_empty: bool) -> Option<(String, Vec<Cow<'_, str>>)> {
    let ids = identifiers(query);
    if !ids.is_empty() {
        let mut needles: Vec<Cow<'_, str>> = Vec::with_capacity(ids.len());
        for t in ids {
            // идентификаторы — как прежде, с повторами (запрос без даты — побайтово прежний)
            needles.push(Cow::Borrowed(t));
            for lit in date_literals(t) {
                if !needles.iter().any(|n| *n == lit) {
                    needles.push(Cow::Owned(lit));
                }
            }
        }
        let fts = needles
            .iter()
            .map(|t| quote(t))
            .collect::<Vec<_>>()
            .join(" OR ");
        return Some((fts, needles));
    }
    let phrase = query.trim();
    (bm25_empty && phrase.chars().count() >= MIN_PREFIX_CHARS)
        .then(|| (quote(phrase), vec![Cow::Borrowed(phrase)]))
}

/// Канал поиска.
#[derive(Clone, Copy)]
enum Channel {
    Bm25,
    Trigram,
}

/// `?start, ?start+1, …` — `n` параметров.
fn placeholders(start: usize, n: usize) -> String {
    (start..start + n)
        .map(|i| format!("?{i}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Таблица FTS, ранжирование и размер выдачи канала.
fn channel_spec(ch: Channel) -> (&'static str, &'static str, i64) {
    match ch {
        Channel::Bm25 => ("chunks_fts", "bm25(chunks_fts, 1.0, 0.5, 0.3)", BM25_LIMIT),
        Channel::Trigram => ("chunks_fts_tri", "bm25(chunks_fts_tri)", TRIGRAM_LIMIT),
    }
}

/// Условие области для `chunks c` с [`TARGET_JOIN`]: `?2` — префикс пути или NULL,
/// пространства — с `?3`, за ними [`TargetArgs`]: «узлы проходят», JSON видов записей,
/// JSON статусов или NULL, область или NULL (см. [`scope_args`]). Префикс сравнивается через
/// substr, а не LIKE: LIKE в SQLite нечувствителен к регистру ASCII и требует экранирования `%` и
/// `_`. У записи пути нет: при префиксе она не проходит. Чанк вложения (`attachment_id`, M5)
/// проходит по своей ветке: вид `attachment`, живой документ и живой узел-владелец, область;
/// префикс, `area`, `certainty` и ссылка на файл — узла-владельца; при `decided_by` — нет.
///
/// **Связь с [`any_live_entry`]** (пропуск пустых каналов, M7.1 задача 9): её условия — часть
/// условий ветки записей отсюда (пространство, `deleted_at`, вид, статус, id). Новое условие
/// ветки записей сужает выдачу и пропуск не ломает; ослабить или изменить там вид, статус или id
/// — значит поправить и её (тест `entry_only_filter_without_live_entries_is_empty`).
fn scope_sql(n_spaces: usize) -> String {
    let sp = placeholders(3, n_spaces);
    let (notes, kinds, statuses, area) = (3 + n_spaces, 4 + n_spaces, 5 + n_spaces, 6 + n_spaces);
    let (cert, by, file, ik) = (7 + n_spaces, 8 + n_spaces, 9 + n_spaces, 10 + n_spaces);
    let att = 11 + n_spaces;
    let eid = 12 + n_spaces;
    format!(
        "((c.node_id IS NOT NULL AND c.attachment_id IS NULL AND ?{notes} AND ?{by} IS NULL
           AND ?{eid} IS NULL
           AND n.deleted_at IS NULL
           AND n.space_id IN ({sp})
           AND (?2 IS NULL OR n.path = ?2 OR substr(n.path, 1, length(?2) + 1) = ?2 || '/')
           AND (?{area} IS NULL OR n.area = ?{area})
           AND (?{cert} IS NULL OR n.certainty IN (SELECT value FROM json_each(?{cert})))
           AND (?{file} IS NULL OR EXISTS (SELECT 1 FROM file_refs fr WHERE fr.owner_kind = 'node'
                AND fr.owner_id = n.id AND fr.path = ?{file})))
          OR (c.attachment_id IS NOT NULL AND ?{att} AND ?{by} IS NULL AND ?{eid} IS NULL
           AND ad.deleted_at IS NULL AND ad.node_id = c.node_id
           AND n.deleted_at IS NULL
           AND n.space_id IN ({sp})
           AND (?2 IS NULL OR n.path = ?2 OR substr(n.path, 1, length(?2) + 1) = ?2 || '/')
           AND (?{area} IS NULL OR n.area = ?{area})
           AND (?{cert} IS NULL OR n.certainty IN (SELECT value FROM json_each(?{cert})))
           AND (?{file} IS NULL OR EXISTS (SELECT 1 FROM file_refs fr WHERE fr.owner_kind = 'node'
                AND fr.owner_id = n.id AND fr.path = ?{file})))
          OR (c.entry_id IS NOT NULL AND ?2 IS NULL AND e.deleted_at IS NULL
           AND e.space_id IN ({sp})
           AND e.kind IN (SELECT value FROM json_each(?{kinds}))
           AND (?{eid} IS NULL OR e.id IN (SELECT value FROM json_each(?{eid})))
           AND (e.status IS NULL OR ?{statuses} IS NULL
                OR e.status IN (SELECT value FROM json_each(?{statuses})))
           AND (?{area} IS NULL OR e.area = ?{area})
           AND (?{cert} IS NULL OR e.certainty IN (SELECT value FROM json_each(?{cert})))
           AND (?{file} IS NULL OR EXISTS (SELECT 1 FROM file_refs fr WHERE fr.owner_kind = 'entry'
                AND fr.owner_id = e.id AND fr.path = ?{file}))
           AND (?{ik} IS NULL OR e.kind <> 'insight'
                OR (json_type(e.data, '$.kind') = 'text'
                    AND json_extract(e.data, '$.kind') IN (SELECT value FROM json_each(?{ik}))))
           AND (?{by} IS NULL OR (e.kind = 'insight'
                AND CASE WHEN json_type(e.data, '$.kind') = 'text'
                         THEN json_extract(e.data, '$.kind') END = 'decision'
                AND CASE WHEN json_type(e.data, '$.decision.decided_by') = 'text'
                         THEN json_extract(e.data, '$.decision.decided_by')
                         ELSE CASE WHEN e.author_kind = 'agent' THEN 'agent'
                                  ELSE 'human' END END = ?{by}))))"
    )
}

/// Параметры [`scope_sql`] после `?1`: префикс, пространства, фильтр целей (последний — «вложения
/// проходят»).
fn scope_args<'a>(
    first: &'a dyn ToSql,
    prefix: &'a Option<&'a str>,
    spaces: &'a [Id],
    t: &'a TargetArgs,
) -> Vec<&'a dyn ToSql> {
    let mut args: Vec<&dyn ToSql> = vec![first, prefix];
    args.extend(spaces.iter().map(|s| s as &dyn ToSql));
    args.push(&t.notes);
    args.push(&t.kinds);
    args.push(&t.statuses);
    args.push(&t.area);
    args.push(&t.certainty);
    args.push(&t.decided_by);
    args.push(&t.file);
    args.push(&t.insight_kinds);
    args.push(&t.attachments);
    args.push(&t.entry_ids);
    args
}

/// JSON-массив чисел для `json_each`: один текст SQL при любом размере списка.
/// Запросы по такому списку и по MATCH используют `CROSS JOIN` — он фиксирует
/// порядок соединения в SQLite: при одном пространстве планировщик иначе
/// обходит все узлы пространства по индексу (`nodes_parent`), что в десятки раз дольше.
fn json_ids(ids: &[i64]) -> String {
    let items: Vec<String> = ids.iter().map(i64::to_string).collect();
    format!("[{}]", items.join(","))
}

/// Кандидат канала: `(seq, цель, это L1 заметки или записи, bm25 канала)`.
type Cand = (i64, TargetRef, bool, f64);

/// Выполняет канал: кандидаты по убыванию релевантности канала. `depth` — предел канала
/// лёгкого поиска (`None` — обычный).
///
/// Ранжирование с соединением `chunks`/`nodes` для каждого совпадения дорого
/// (на 30 тыс. чанков частое слово — ~30 мс), поэтому сначала берётся
/// глобальный top `limit × OVERSAMPLE` только из индекса FTS, затем к нему
/// применяется фильтр области. Порядок фильтр сохраняет, поэтому результат
/// точный, если после фильтра осталось не меньше `limit`; иначе (большая часть
/// совпадений вне области) выполняется полный запрос с фильтром.
fn run_channel(
    c: &Connection,
    ch: Channel,
    fts: &str,
    prefix: Option<&str>,
    spaces: &[Id],
    targets: &TargetArgs,
    depth: Option<usize>,
) -> Result<Vec<Cand>, StoreError> {
    let (table, order, limit) = channel_spec(ch);
    // лёгкий поиск ([`LightSearch::channel_depth`]): канал короче, но не длиннее обычного
    let limit = depth.map_or(limit, |d| {
        limit.min(i64::try_from(d).unwrap_or(limit)).max(1)
    });
    let over = limit * OVERSAMPLE;
    let mut st = c.prepare_cached(&format!(
        "SELECT rowid, {order} FROM {table} WHERE {table} MATCH ?1 ORDER BY {order}, rowid LIMIT {over}"
    ))?;
    let top_raw: Vec<(i64, f64)> = st
        .query_map([fts], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let top: Vec<i64> = top_raw.iter().map(|t| t.0).collect();
    if top.is_empty() {
        return Ok(Vec::new());
    }

    let ids = json_ids(&top);
    let args = scope_args(&ids, &prefix, spaces, targets);
    let mut st = c.prepare_cached(&format!(
        "SELECT c.seq, c.node_id, c.entry_id, c.attachment_id, c.level = 'note'
         FROM json_each(?1) j
         CROSS JOIN chunks c ON c.seq = j.value
         {TARGET_JOIN}
         WHERE {}",
        scope_sql(spaces.len())
    ))?;
    let allowed: HashMap<i64, (TargetRef, bool)> = st
        .query_map(params_from_iter(args), |r| {
            Ok((
                r.get(0)?,
                (chunk_target(r.get(1)?, r.get(2)?, r.get(3)?)?, r.get(4)?),
            ))
        })?
        .collect::<Result<_, _>>()?;
    let out: Vec<Cand> = top_raw
        .iter()
        .filter_map(|(seq, raw)| {
            allowed
                .get(seq)
                .map(|(node, note)| (*seq, *node, *note, *raw))
        })
        .take(limit as usize)
        .collect();
    if out.len() as i64 == limit || (top.len() as i64) < over {
        return Ok(out);
    }

    let args = scope_args(&fts, &prefix, spaces, targets);
    let mut st = c.prepare_cached(&format!(
        "SELECT f.rowid, c.node_id, c.entry_id, c.attachment_id, c.level = 'note', {order}
         FROM {table} f
         CROSS JOIN chunks c ON c.seq = f.rowid
         {TARGET_JOIN}
         WHERE {table} MATCH ?1 AND {}
         ORDER BY {order}, f.rowid
         LIMIT {limit}",
        scope_sql(spaces.len())
    ))?;
    let rows = st.query_map(params_from_iter(args), |r| {
        Ok((
            r.get(0)?,
            chunk_target(r.get(1)?, r.get(2)?, r.get(3)?)?,
            r.get(4)?,
            r.get(5)?,
        ))
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Итоговый кандидат после слияния.
struct Ranked {
    seq: i64,
    score: f64,
    /// Найден каналом bm25 (сниппет — через FTS5 `snippet()`).
    in_bm25: bool,
    /// Найден каналом `alias` (сниппет — через `snippet()`, если не найден `bm25`).
    in_alias: bool,
}

/// Полнотекстовый поиск по чанкам живых узлов и записей в пределах `space_ids`,
/// `path_prefix` и фильтра целей.
/// Запрос без слов (и без фразы для trigram) — пустая выдача.
/// `top_k` вне 1..=100, пустой `space_ids` или запрос длиннее 512 символов → `BadInput`.
pub async fn search_fts(db: &Db, q: FtsQuery) -> Result<Vec<FtsHit>, StoreError> {
    let (spaces, prefix) = check_query(&q)?;
    db.read(move |c| {
        // один снимок данных для обоих шагов; транзакция только читает и
        // откатывается при выходе
        let tx = c.unchecked_transaction()?;
        // канал alias — только у гибридного поиска ([`search_fts_channels`])
        let ch = run_channels(
            &tx,
            &q.text,
            prefix.as_deref(),
            &spaces,
            &q.targets.args(),
            &[],
            None,
            false,
            q.drop_stop_words,
        )?;
        let ranked = merge(ch.a, ch.b, q.top_k);
        let needles: Vec<&str> = ch.needles.iter().map(AsRef::as_ref).collect();
        fetch_hits(&tx, &ranked, ch.a_fts.as_deref(), None, &needles, true)
    })
    .await
}

/// Каналы FTS по отдельности: кандидаты в порядке канала (лучший первый).
#[derive(Debug, Clone, Default)]
pub struct FtsChannels {
    /// `bm25` (unicode61), до 50.
    pub bm25: Vec<FtsHit>,
    /// `trigram`, до 20: только если в запросе есть идентификаторы (или bm25 пуст).
    pub trigram: Vec<FtsHit>,
    /// Канал `alias` (словарь, M4.5), до 50; пуст без групп расширения. Чанк, найденный и
    /// основным каналом, есть в обоих списках.
    pub alias: Vec<FtsHit>,
    /// `alias` получен ослабленным запросом (любое слово).
    pub alias_relaxed: bool,
    /// `bm25` получен ослабленным запросом (любое слово): строгий (все слова) ничего не
    /// нашёл. Такие хиты слабее — гибрид даёт им отдельный вес (`search.w_fts_relaxed`).
    pub relaxed: bool,
}

/// Термин счёта документов (M8.4, вес ключей запроса препроцессинга по IDF, [`term_doc_freq`]):
/// основа слова — префиксом (`"осн"*`), пара основ подряд — рядом (`NEAR("a"* "b"*, 1)`),
/// идентификатор — фразой его слов (`"crates src lib rs"`). Слова — в нижнем регистре.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DfTerm {
    Prefix(String),
    Pair(String, String),
    Phrase(Vec<String>),
}

/// Строка FTS5 в кавычках (кавычка внутри — удвоенная).
fn fts_quoted(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}

impl DfTerm {
    /// Выражение `MATCH`; пустой термин — `None`.
    fn expr(&self) -> Option<String> {
        let ok = |s: &String| !s.trim().is_empty();
        match self {
            DfTerm::Prefix(s) if ok(s) => Some(format!("{}*", fts_quoted(s))),
            DfTerm::Pair(a, b) if ok(a) && ok(b) => {
                Some(format!("NEAR({}* {}*, 1)", fts_quoted(a), fts_quoted(b)))
            }
            DfTerm::Phrase(ws) if ws.iter().any(ok) => {
                let ws: Vec<&str> = ws
                    .iter()
                    .map(String::as_str)
                    .filter(|w| !w.is_empty())
                    .collect();
                Some(fts_quoted(&ws.join(" ")))
            }
            _ => None,
        }
    }
}

/// Число листов базы и число листов с каждым термином `terms` (FTS5 `chunks_fts`, без области:
/// частота слова в памяти пользователя). Термин, который FTS не разобрал, — 0.
pub async fn term_doc_freq(db: &Db, terms: Vec<DfTerm>) -> Result<(u64, Vec<u64>), StoreError> {
    db.read(move |c| {
        let n: i64 = c.query_row("SELECT count(*) FROM chunks", [], |r| r.get(0))?;
        let mut st =
            c.prepare_cached("SELECT count(*) FROM chunks_fts WHERE chunks_fts MATCH ?1")?;
        let out = terms
            .iter()
            .map(|t| {
                t.expr()
                    .and_then(|e| st.query_row([e], |r| r.get::<_, i64>(0)).ok())
                    .map_or(0, |n| u64::try_from(n).unwrap_or(0))
            })
            .collect();
        Ok((u64::try_from(n).unwrap_or(0), out))
    })
    .await
}

/// Кандидаты каналов `bm25` и `trigram` без слияния (гибридный поиск): та же область и
/// те же правила запроса, что у [`search_fts`], но без лимита на узел, без `top_k` и без
/// правила для L1 заметки — их применяет `zam-search`. Чанк, найденный обоими каналами,
/// есть в обоих списках. `top_k` запроса не используется, но проверяется, как и
/// остальные поля.
pub async fn search_fts_channels(db: &Db, q: FtsQuery) -> Result<FtsChannels, StoreError> {
    fts_channels(db, q, None).await
}

/// [`search_fts_channels`] для выдачи с малым `top_k` (M6 §16): каналы не длиннее
/// `light.channel_depth`, сниппеты — только при `light.snippets`. Порядок канала тот же, что у
/// начала обычного: первые `channel_depth` кандидатов совпадают.
pub async fn search_fts_channels_light(
    db: &Db,
    q: FtsQuery,
    light: LightSearch,
) -> Result<FtsChannels, StoreError> {
    fts_channels(db, q, Some(light)).await
}

/// Есть ли в пространствах `spaces` живая запись видов, статусов и id фильтра `t` — условия
/// ветки записей [`scope_sql`] без остальных (область, `certainty`, файл…): нет такой записи — нет
/// и чанка записи, который фильтр пропустил бы. Индекс `(space_id, kind)`. Менять — вместе с
/// веткой записей [`scope_sql`].
fn any_live_entry(c: &Connection, spaces: &[Id], t: &TargetArgs) -> Result<bool, StoreError> {
    let sql = format!(
        "SELECT EXISTS (SELECT 1 FROM entries e
           WHERE e.space_id IN ({}) AND e.deleted_at IS NULL
             AND e.kind IN (SELECT value FROM json_each(?1))
             AND (e.status IS NULL OR ?2 IS NULL OR e.status IN (SELECT value FROM json_each(?2)))
             AND (?3 IS NULL OR e.id IN (SELECT value FROM json_each(?3))))",
        placeholders(4, spaces.len())
    );
    let mut args: Vec<&dyn ToSql> = vec![&t.kinds, &t.statuses, &t.entry_ids];
    args.extend(spaces.iter().map(|s| s as &dyn ToSql));
    Ok(c.prepare_cached(&sql)?
        .query_row(params_from_iter(args), |r| r.get(0))?)
}

async fn fts_channels(
    db: &Db,
    q: FtsQuery,
    light: Option<LightSearch>,
) -> Result<FtsChannels, StoreError> {
    let (spaces, prefix) = check_query(&q)?;
    // счёт проходов (тест пропуска пустых каналов) — только при включённом флаге: без него ни
    // блокировки, ни копии пути
    #[cfg(feature = "test-hooks")]
    let counted = crate::test_hooks::fts_counting().then(|| db.path().to_path_buf());
    db.read(move |c| {
        let tx = c.unchecked_transaction()?;
        let targs = q.targets.args();
        // фильтр только по записям (без заметок и вложений), а живых записей его видов и статусов
        // в области нет — каналы пусты без MATCH: ответ тот же, что у трёх пустых проходов
        // (строгий, ослабленный, триграммы). Подсказка-задача к `prompt` на базе без открытых задач
        // платила за них на каждом запросе (M7.1 §4.8, профиль задачи 9: 0,6 мс вместе с
        // промахами кэша подготовленных запросов)
        if !targs.notes && !targs.attachments && !any_live_entry(&tx, &spaces, &targs)? {
            return Ok(FtsChannels::default());
        }
        #[cfg(feature = "test-hooks")]
        if let Some(path) = &counted {
            crate::test_hooks::fts_channels_ran(path);
        }
        let ch = run_channels(
            &tx,
            &q.text,
            prefix.as_deref(),
            &spaces,
            &targs,
            &q.alias_groups,
            light.map(|l| l.channel_depth),
            light.is_some_and(|l| l.any_terms),
            q.drop_stop_words,
        )?;
        let in_a: HashSet<i64> = ch.a.iter().map(|c| c.0).collect();
        let in_alias: HashSet<i64> = ch.alias.iter().map(|c| c.0).collect();
        // текст и сниппеты — одним шагом для объединения каналов; сниппет чанка,
        // найденного bm25, — из FTS5 `snippet()`
        let mut all: Vec<Ranked> = Vec::with_capacity(ch.a.len() + ch.b.len() + ch.alias.len());
        for (seq, _, _, _) in ch.a.iter().chain(&ch.alias).chain(&ch.b) {
            if !all.iter().any(|r| r.seq == *seq) {
                all.push(Ranked {
                    seq: *seq,
                    score: 0.0,
                    in_bm25: in_a.contains(seq),
                    in_alias: in_alias.contains(seq),
                });
            }
        }
        let hits: HashMap<String, FtsHit> = fetch_hits(
            &tx,
            &all,
            ch.a_fts.as_deref(),
            ch.alias_fts.as_deref(),
            &ch.needles.iter().map(AsRef::as_ref).collect::<Vec<&str>>(),
            light.is_none_or(|l| l.snippets),
        )?
        .into_iter()
        .map(|h| (h.chunk_id.clone(), h))
        .collect();
        let seq_ids: HashMap<i64, String> = chunk_ids_of(&tx, &all)?;
        let take = |l: &[Cand]| -> Vec<FtsHit> {
            l.iter()
                .enumerate()
                .filter_map(|(i, (seq, _, _, raw))| {
                    let mut h = hits.get(seq_ids.get(seq)?)?.clone();
                    h.score = 1.0 / (i + 1) as f64;
                    h.raw_score = *raw;
                    Some(h)
                })
                .collect()
        };
        Ok(FtsChannels {
            bm25: take(&ch.a),
            trigram: take(&ch.b),
            alias: take(&ch.alias),
            alias_relaxed: ch.alias_relaxed && !ch.alias.is_empty(),
            relaxed: ch.relaxed && !ch.a.is_empty(),
        })
    })
    .await
}

/// Документная частота слов среди insight области ([`insight_term_docs`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TermDocs {
    /// Действующих insight области.
    pub docs: usize,
    /// По каждому слову запроса — insight, в чанках которых есть слово с этим началом.
    pub df: Vec<usize>,
    /// Проходов индекса FTS в этом вызове (слов, которых не было в кэше версии; 0 — всё из кэша).
    pub matched: usize,
}

/// Версия insight области: число действующих, сумма их ревизий и наибольший `rowid` записи —
/// меняется при создании, правке, смене статуса, удалении и восстановлении insight.
type InsightVersion = (i64, i64, i64);

/// Кэш частоты слов области ([`insight_term_docs`]): чанки insight версии и найденные частоты.
struct TermDocsArea {
    version: InsightVersion,
    /// `seq` чанка insight → номер insight.
    doc_of: std::sync::Arc<HashMap<i64, usize>>,
    docs: usize,
    /// Диапазон `seq` чанков insight: проход индекса FTS — только по нему.
    lo: i64,
    hi: i64,
    df: HashMap<String, usize>,
}

/// Область кэша частоты: база (путь файла), пространства и статусы.
type TermDocsKey = (std::path::PathBuf, Vec<Id>, Vec<String>);

/// Областей в кэше частоты, не больше (больше — кэш сбрасывается целиком).
const TERM_DOCS_AREAS_MAX: usize = 64;
/// Слов с частотой в области, не больше (больше — частоты области сбрасываются).
const TERM_DOCS_TERMS_MAX: usize = 8192;

fn term_docs_cache() -> &'static std::sync::Mutex<HashMap<TermDocsKey, TermDocsArea>> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<HashMap<TermDocsKey, TermDocsArea>>> =
        std::sync::OnceLock::new();
    CACHE.get_or_init(Default::default)
}

/// Документная частота слов среди действующих insight (M7.1 §4.6 п. 3: частые слова ошибки
/// `/recall(post_tool)`): insight — живые записи вида `insight` в `space_ids` со статусом из
/// `statuses`; частота слова — сколько из них имеют в чанках слово с этим началом (тот же терм
/// FTS, что у поиска: `"слово"*` от 3 символов, короче — точное; все колонки `chunks_fts`).
///
/// Цена (ревью задачи 8, M-3): кэш процесса по области — по образцу кэша словаря сервера, версия
/// читается на каждое обращение одним запросом по `entries` ([`InsightVersion`]); при той же
/// версии чанки insight и уже найденные частоты берутся из кэша, а индекс FTS проходится только для
/// новых слов и только в диапазоне `seq` чанков insight (`rowid BETWEEN`, как у
/// [`focus_leaves`]); другая версия — чанки читаются заново, частоты сбрасываются. Перенарезка
/// чанков без новой ревизии (перемаскировка секретов) версию не меняет: до следующей правки insight
/// частота новых слов может быть занижена — слово тогда не считается частым. Пустые `space_ids`
/// или `terms` — нули без запросов.
pub async fn insight_term_docs(
    db: &Db,
    space_ids: Vec<Id>,
    statuses: Vec<String>,
    terms: Vec<String>,
) -> Result<TermDocs, StoreError> {
    if space_ids.is_empty() || terms.is_empty() {
        return Ok(TermDocs {
            docs: 0,
            df: vec![0; terms.len()],
            matched: 0,
        });
    }
    let path = db.path().to_path_buf();
    db.read(move |c| {
        let tx = c.unchecked_transaction()?;
        let statuses_json = serde_json::Value::from(statuses.clone()).to_string();
        let mut args: Vec<&dyn ToSql> = vec![&statuses_json];
        args.extend(space_ids.iter().map(|s| s as &dyn ToSql));
        let scope = format!(
            "e.kind = 'insight' AND e.deleted_at IS NULL AND e.space_id IN ({})
               AND e.status IN (SELECT value FROM json_each(?1))",
            placeholders(2, space_ids.len())
        );
        let version: InsightVersion = tx
            .prepare_cached(&format!(
                "SELECT count(*), coalesce(sum(e.current_rev), 0), coalesce(max(e.rowid), 0)
                 FROM entries e WHERE {scope}"
            ))?
            .query_row(params_from_iter(args.iter()), |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })?;
        let key: TermDocsKey = (path, space_ids.clone(), statuses);
        let lock = || {
            term_docs_cache()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        };
        // версия та же — чанки и найденные частоты из кэша; иначе чанки — заново
        let cached = lock()
            .get(&key)
            .filter(|a| a.version == version)
            .map(|a| (a.doc_of.clone(), a.docs, a.lo, a.hi));
        let (doc_of, docs, lo, hi) = match cached {
            Some(c) => c,
            None => {
                let mut st = tx.prepare_cached(&format!(
                    "SELECT c.seq, e.id FROM entries e CROSS JOIN chunks c ON c.entry_id = e.id
                     WHERE {scope}"
                ))?;
                let mut doc_of: HashMap<i64, usize> = HashMap::new();
                let mut ids: HashMap<Id, usize> = HashMap::new();
                let rows = st.query_map(params_from_iter(args.iter()), |r| {
                    Ok((r.get::<_, i64>(0)?, r.get::<_, Id>(1)?))
                })?;
                for row in rows {
                    let (seq, id) = row?;
                    let next = ids.len();
                    doc_of.insert(seq, *ids.entry(id).or_insert(next));
                }
                let (lo, hi) = doc_of
                    .keys()
                    .fold((i64::MAX, i64::MIN), |(a, b), &k| (a.min(k), b.max(k)));
                let area = TermDocsArea {
                    version,
                    doc_of: std::sync::Arc::new(doc_of),
                    docs: ids.len(),
                    lo,
                    hi,
                    df: HashMap::new(),
                };
                let out = (area.doc_of.clone(), area.docs, lo, hi);
                let mut m = lock();
                if m.len() >= TERM_DOCS_AREAS_MAX && !m.contains_key(&key) {
                    m.clear();
                }
                m.insert(key.clone(), area);
                out
            }
        };
        // частоты — только той же версии: между двумя захватами замка другой запрос мог положить
        // область другой версии (финальное ревью M7.1, отложенный Minor задачи 8)
        let known: HashMap<String, usize> = lock()
            .get(&key)
            .filter(|a| a.version == version)
            .map_or_else(HashMap::new, |a| {
                terms
                    .iter()
                    .filter_map(|t| a.df.get(t).map(|n| (t.clone(), *n)))
                    .collect()
            });
        let missing: Vec<&String> = terms
            .iter()
            .filter(|t| !known.contains_key(*t))
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        let mut found: HashMap<String, usize> = HashMap::new();
        if docs > 0 {
            let mut st = tx.prepare_cached(
                "SELECT rowid FROM chunks_fts WHERE chunks_fts MATCH ?1 AND rowid BETWEEN ?2 AND ?3",
            )?;
            for t in &missing {
                let mut with: HashSet<usize> = HashSet::new();
                if !t.is_empty() {
                    for seq in st.query_map(params![quote_term(t), lo, hi], |r| r.get::<_, i64>(0))? {
                        if let Some(d) = doc_of.get(&seq?) {
                            with.insert(*d);
                        }
                    }
                }
                found.insert((*t).clone(), with.len());
            }
        } else {
            found.extend(missing.iter().map(|t| ((*t).clone(), 0)));
        }
        if let Some(a) = lock().get_mut(&key).filter(|a| a.version == version) {
            if a.df.len() + found.len() > TERM_DOCS_TERMS_MAX {
                a.df.clear();
            }
            a.df.extend(found.iter().map(|(t, n)| (t.clone(), *n)));
        }
        let df = terms
            .iter()
            .map(|t| known.get(t).or_else(|| found.get(t)).copied().unwrap_or(0))
            .collect();
        Ok(TermDocs {
            docs,
            df,
            matched: if docs > 0 { missing.len() } else { 0 },
        })
    })
    .await
}

/// `seq → chunks.id` для кандидатов.
fn chunk_ids_of(c: &Connection, ranked: &[Ranked]) -> Result<HashMap<i64, String>, StoreError> {
    if ranked.is_empty() {
        return Ok(HashMap::new());
    }
    let seqs: Vec<i64> = ranked.iter().map(|r| r.seq).collect();
    let mut st = c.prepare_cached(
        "SELECT c.seq, c.id FROM json_each(?1) j CROSS JOIN chunks c ON c.seq = j.value",
    )?;
    let rows = st.query_map([json_ids(&seqs)], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Кандидаты каналов, запрос bm25 (для `snippet()`) и подстроки trigram.
struct Channels<'q> {
    a: Vec<Cand>,
    b: Vec<Cand>,
    /// Канал `alias`; пуст без групп расширения.
    alias: Vec<Cand>,
    a_fts: Option<String>,
    /// Запрос канала `alias` (для `snippet()`).
    alias_fts: Option<String>,
    /// `a` — по ослабленному запросу.
    relaxed: bool,
    /// `alias` — по ослабленному запросу.
    alias_relaxed: bool,
    /// Подстроки сниппета trigram-хитов (с формами дат — свои строки).
    needles: Vec<Cow<'q, str>>,
}

/// Канал A (строгий запрос, при пустой выдаче — ослабленный; `any` — сразу ослабленный,
/// [`LightSearch::any_terms`]) и канал B; `drop_stop` — без служебных слов в запросах `bm25` и
/// `alias` ([`fts_terms`], [`FtsQuery::drop_stop_words`]). Даты запроса ([`query_dates`], M7.5
/// §8.4) — группами фраз в `bm25` и `alias` и формами в trigram; «одно слово — без ослабленного» —
/// по частям запроса (дата — одна часть).
#[allow(clippy::too_many_arguments)]
fn run_channels<'q>(
    tx: &Connection,
    text: &'q str,
    prefix: Option<&str>,
    spaces: &[Id],
    t: &TargetArgs,
    groups: &[AliasGroup],
    depth: Option<usize>,
    any: bool,
    drop_stop: bool,
) -> Result<Channels<'q>, StoreError> {
    let dates = query_dates(text);
    let n_terms = if dates.is_empty() {
        fts_terms(text, drop_stop).len()
    } else {
        fts_parts(text, drop_stop, &dates).len()
    };
    let mut a_fts = if any {
        None
    } else {
        fts_query_dated(text, " ", drop_stop, &dates)
    };
    let mut relaxed = false;
    let mut a = match &a_fts {
        Some(fts) => run_channel(tx, Channel::Bm25, fts, prefix, spaces, t, depth)?,
        None => Vec::new(),
    };
    if a.is_empty() && (any || n_terms > 1) {
        a_fts = fts_query_dated(text, " OR ", drop_stop, &dates);
        // запрос из одного слова и «любым словом» — строгий
        relaxed = n_terms > 1;
        if let Some(fts) = &a_fts {
            a = run_channel(tx, Channel::Bm25, fts, prefix, spaces, t, depth)?;
        }
    }
    let mut alias: Vec<Cand> = Vec::new();
    let mut alias_fts_q: Option<String> = None;
    let mut alias_relaxed = false;
    if !groups.is_empty() {
        alias_fts_q = alias_fts_with(text, groups, " AND ", drop_stop, &dates);
        if let Some(fts) = &alias_fts_q {
            alias = run_channel(tx, Channel::Bm25, fts, prefix, spaces, t, depth)?;
        }
        if alias.is_empty() && n_terms > 1 {
            alias_fts_q = alias_fts_with(text, groups, " OR ", drop_stop, &dates);
            alias_relaxed = true;
            if let Some(fts) = &alias_fts_q {
                alias = run_channel(tx, Channel::Bm25, fts, prefix, spaces, t, depth)?;
            }
        }
    }
    let (b, needles) = match trigram_query(text, a.is_empty()) {
        Some((fts, needles)) => (
            run_channel(tx, Channel::Trigram, &fts, prefix, spaces, t, depth)?,
            needles,
        ),
        None => (Vec::new(), Vec::new()),
    };
    Ok(Channels {
        a,
        b,
        alias,
        a_fts,
        alias_fts: alias_fts_q,
        relaxed,
        alias_relaxed,
        needles,
    })
}

/// Проверка запроса: `(пространства без повторов, нормализованный префикс)`.
fn check_query(q: &FtsQuery) -> Result<(Vec<Id>, Option<String>), StoreError> {
    if !(1..=TOP_K_MAX).contains(&q.top_k) {
        return Err(StoreError::BadInput(format!(
            "top_k должен быть в 1..={TOP_K_MAX}, получено {}",
            q.top_k
        )));
    }
    if q.space_ids.is_empty() {
        return Err(StoreError::BadInput(
            "не задано ни одного пространства".into(),
        ));
    }
    if q.text.chars().count() > QUERY_MAX_CHARS {
        return Err(StoreError::BadInput(format!(
            "запрос длиннее {QUERY_MAX_CHARS} символов"
        )));
    }
    let mut spaces = q.space_ids.clone();
    spaces.sort();
    spaces.dedup();
    Ok((spaces, norm_prefix(q.path_prefix.as_deref())))
}

/// Префикс пути без завершающих `/`; пустой — `None`.
fn norm_prefix(p: Option<&str>) -> Option<String> {
    p.map(|p| p.trim_end_matches('/'))
        .filter(|p| !p.is_empty())
        .map(str::to_string)
}

/// Область для [`live_chunks`].
#[derive(Debug, Clone)]
pub struct ChunkScope {
    /// Разрешённые пространства; пусто — пустая выдача.
    pub space_ids: Vec<Id>,
    /// Префикс пути (как в [`FtsQuery`]).
    pub path_prefix: Option<String>,
    /// Только цели, которые векторизуются (`index_state <> 'excluded'`): для векторных
    /// хитов — точка исключённого узла могла остаться в Qdrant.
    pub indexable_only: bool,
    /// Виды и статусы целей (как в [`FtsQuery`]).
    pub targets: TargetFilter,
}

/// Чанки `ids` живых узлов и записей области (с текстом, без сниппета, `score = 0`) в
/// порядке `ids`; отсутствующие (старая ревизия, цель удалена или в корзине, вне области
/// или фильтра целей, исключена при `indexable_only`) пропускаются. Источник истины для
/// векторных хитов: точки в Qdrant могут пережить неудачное задание `delete`.
pub async fn live_chunks(
    db: &Db,
    ids: Vec<String>,
    scope: ChunkScope,
) -> Result<Vec<FtsHit>, StoreError> {
    if ids.is_empty() || scope.space_ids.is_empty() {
        return Ok(Vec::new());
    }
    let prefix = norm_prefix(scope.path_prefix.as_deref());
    let list = serde_json::Value::from(ids.clone()).to_string();
    let t = scope.targets.args();
    db.read(move |c| {
        let prefix = prefix.as_deref();
        let args = scope_args(&list, &prefix, &scope.space_ids, &t);
        let mut st = c.prepare_cached(&format!(
            "SELECT {HIT_COLS}
             FROM json_each(?1) j
             CROSS JOIN chunks c ON c.id = j.value
             {TARGET_JOIN}
             WHERE {} {}",
            scope_sql(scope.space_ids.len()),
            if scope.indexable_only {
                "AND coalesce(n.index_state, e.index_state) <> 'excluded'"
            } else {
                ""
            }
        ))?;
        let rows = st.query_map(params_from_iter(args), |r| hit_row(r, 0))?;
        let mut by_id: HashMap<String, FtsHit> = rows
            .map(|h| h.map(|h| (h.chunk_id.clone(), h)))
            .collect::<Result<_, _>>()?;
        Ok(ids.iter().filter_map(|id| by_id.remove(id)).collect())
    })
    .await
}

/// Папка векторного канала папок, прошедшая проверку по SQLite ([`live_folders`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderRow {
    pub id: Id,
    pub space_id: Id,
    pub path: String,
    /// Свёртка L0 папки (§8.3), замаскированная сканером секретов.
    pub l0: Option<String>,
    /// Живых (не удалённых и не в корзине) детей первого уровня.
    pub child_count: i64,
}

/// Папки `ids` (точки уровня `folder` векторной выдачи) в порядке `ids`: только живые
/// (не удалённые, не в корзине) папки пространств `space_ids`, кроме Human, под префиксом
/// `path_prefix` (по целым сегментам; сама папка с этим путём проходит). Отсутствующие и
/// не прошедшие проверку пропускаются: точка в Qdrant может пережить удаление папки.
/// Пустой `space_ids` — пустая выдача.
pub async fn live_folders(
    db: &Db,
    ids: Vec<Id>,
    space_ids: &[Id],
    path_prefix: Option<&str>,
) -> Result<Vec<FolderRow>, StoreError> {
    if ids.is_empty() || space_ids.is_empty() {
        return Ok(Vec::new());
    }
    let prefix = norm_prefix(path_prefix);
    let spaces = space_ids.to_vec();
    let list =
        serde_json::Value::from(ids.iter().map(Id::to_string).collect::<Vec<_>>()).to_string();
    db.read(move |c| {
        let mut st = c.prepare_cached(&format!(
            "SELECT n.id, n.space_id, n.path, n.l0,
                    (SELECT count(*) FROM nodes ch
                     WHERE ch.space_id = n.space_id AND ch.parent_id = n.id
                       AND ch.deleted_at IS NULL)
             FROM json_each(?1) j
             CROSS JOIN nodes n ON n.id = j.value
             JOIN spaces s ON s.id = n.space_id
             WHERE n.kind = 'folder' AND n.deleted_at IS NULL AND s.kind <> 'human'
               AND n.space_id IN ({})
               AND (?2 IS NULL OR n.path = ?2 OR substr(n.path, 1, length(?2) + 1) = ?2 || '/')",
            placeholders(3, spaces.len())
        ))?;
        let mut args: Vec<&dyn ToSql> = vec![&list, &prefix];
        args.extend(spaces.iter().map(|s| s as &dyn ToSql));
        let rows = st.query_map(params_from_iter(args), |r| {
            Ok(FolderRow {
                id: r.get(0)?,
                space_id: r.get(1)?,
                path: r.get(2)?,
                l0: r.get(3)?,
                child_count: r.get(4)?,
            })
        })?;
        let mut by_id: HashMap<Id, FolderRow> = rows
            .map(|f| f.map(|f| (f.id, f)))
            .collect::<Result<_, _>>()?;
        Ok(ids.iter().filter_map(|id| by_id.remove(id)).collect())
    })
    .await
}

/// Лист заметки или записи журнала для замены сводки (§9.2 п. 6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeafChunk {
    pub chunk_id: String,
    pub heading_path: String,
    pub ordinal: i64,
    pub text: String,
    pub context_prefix: String,
    /// Ключ кэша `embeddings` (`chunks.embed_key`): эмбеддинг листа без чтения текста.
    pub embed_key: String,
}

/// Листы (`level = 'chunk'`) узла по порядку.
pub async fn node_leaves(db: &Db, node: Id) -> Result<Vec<LeafChunk>, StoreError> {
    let t = TargetRef {
        kind: TargetKind::Node,
        id: node,
    };
    Ok(leaves_of_targets(db, vec![t], true)
        .await?
        .remove(&t)
        .unwrap_or_default())
}

/// Листы нескольких целей (узлов и записей журналов) одним чтением: `цель → листы по
/// порядку`; цели без листов в ответе нет (замена сводок листами в поиске — без запроса на
/// каждую сводку). `with_text = false` — без `text` и `context_prefix` (пустые строки):
/// тексты сотен листов не читаются, если нужны только пути, порядок и ключи кэша эмбеддингов.
pub async fn leaves_of_targets(
    db: &Db,
    targets: Vec<TargetRef>,
    with_text: bool,
) -> Result<HashMap<TargetRef, Vec<LeafChunk>>, StoreError> {
    if targets.is_empty() {
        return Ok(HashMap::new());
    }
    db.read(move |c| {
        // один снимок и один подготовленный запрос по индексу `chunks_node` (`chunks_entry`)
        // на цель: соединение с json_each здесь медленнее (сортировка всех листов)
        let tx = c.unchecked_transaction()?;
        let sql = |col: &str| {
            format!(
                "SELECT id, heading_path, ordinal,
                        CASE WHEN ?2 THEN text ELSE '' END,
                        CASE WHEN ?2 THEN context_prefix ELSE '' END,
                        embed_key
                 FROM chunks WHERE {col} = ?1 AND {col} IS NOT NULL AND level = 'chunk'
                 ORDER BY ordinal"
            )
        };
        let mut by_node = tx.prepare_cached(&sql("node_id"))?;
        let mut by_entry = tx.prepare_cached(&sql("entry_id"))?;
        let mut out: HashMap<TargetRef, Vec<LeafChunk>> = HashMap::new();
        for t in targets {
            let st = match t.kind {
                TargetKind::Node => &mut by_node,
                TargetKind::Entry => &mut by_entry,
                // листов (`level = 'chunk'`) у документа вложения нет
                TargetKind::Attachment => continue,
            };
            let rows = st.query_map(params![t.id, with_text], |r| {
                Ok(LeafChunk {
                    chunk_id: r.get(0)?,
                    heading_path: r.get(1)?,
                    ordinal: r.get(2)?,
                    text: r.get(3)?,
                    context_prefix: r.get(4)?,
                    // NULL только у строк в обход записи чанков (база дозаполняется при открытии)
                    embed_key: r.get::<_, Option<String>>(5)?.unwrap_or_default(),
                })
            })?;
            let leaves: Vec<LeafChunk> = rows.collect::<Result<_, _>>()?;
            if !leaves.is_empty() {
                out.insert(t, leaves);
            }
        }
        Ok(out)
    })
    .await
}

/// Первый лист (`level = 'chunk'`, наименьший `ordinal`) каждой цели — узла или записи:
/// `цель → id чанка`; целей без листов в ответе нет. Карточка соседа по графу в
/// `expand=graph` поиска (область и фильтры проверяет [`live_chunks`]).
pub async fn first_leaves(
    db: &Db,
    targets: Vec<TargetRef>,
) -> Result<HashMap<TargetRef, String>, StoreError> {
    if targets.is_empty() {
        return Ok(HashMap::new());
    }
    db.read(move |c| {
        let tx = c.unchecked_transaction()?;
        let mut by_node = tx.prepare_cached(
            "SELECT id FROM chunks WHERE node_id = ?1 AND level = 'chunk' ORDER BY ordinal LIMIT 1",
        )?;
        let mut by_entry = tx.prepare_cached(
            "SELECT id FROM chunks WHERE entry_id = ?1 AND level = 'chunk' ORDER BY ordinal LIMIT 1",
        )?;
        let mut out = HashMap::new();
        for t in targets {
            let st = match t.kind {
                TargetKind::Node => &mut by_node,
                TargetKind::Entry => &mut by_entry,
                // листов (`level = 'chunk'`) у документа вложения нет
                TargetKind::Attachment => continue,
            };
            if let Some(id) = st
                .query_row([t.id], |r| r.get::<_, String>(0))
                .optional()?
            {
                out.insert(t, id);
            }
        }
        Ok(out)
    })
    .await
}

/// Лист цели (узла или записи журнала) с числом найденных в нём слов запроса
/// ([`leaf_term_hits`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeafHit {
    pub target: TargetRef,
    pub chunk_id: String,
    pub heading_path: String,
    pub ordinal: i64,
    /// Сколько слов запроса найдено в листе (≥ 1).
    pub hits: usize,
}

/// Листы целей `targets` (узлов и записей журналов), в которых FTS5 находит слова запроса
/// (`needles`, каждое — как запрос [`sanitize_fts`]), с числом найденных слов; по цели и
/// `ordinal`. Листы без совпадений в ответ не входят. Тексты не читаются; в одной читающей
/// транзакции: листы целей (по индексам `chunks_node` и `chunks_entry`) и по одному проходу
/// индекса FTS на слово — только `rowid` совпадений, пересечение с листами — в памяти.
///
/// Соединение совпадений с `chunks` и фильтр по узлам в SQL (как было) читали строку
/// `chunks` на каждое совпадение: на 10 тыс. заметок частое слово («и», «the») — 16 тыс.
/// строк и 25 мс; проверка `MATCH … AND rowid = c.seq` по каждому листу — 0,05–0,1 мс на
/// лист и слово, сотни листов у окна сводок. Проход одних `rowid` — 2–5 мс на самое
/// частое слово (замеры `cargo xtask bench`, задача 15 M2).
pub async fn leaf_term_hits(
    db: &Db,
    targets: Vec<TargetRef>,
    needles: Vec<String>,
) -> Result<Vec<LeafHit>, StoreError> {
    if targets.is_empty() || needles.is_empty() {
        return Ok(Vec::new());
    }
    let list = |kind: TargetKind| {
        serde_json::Value::from(
            targets
                .iter()
                .filter(|t| t.kind == kind)
                .map(|t| t.id.to_string())
                .collect::<Vec<_>>(),
        )
        .to_string()
    };
    let lists = [
        (TargetKind::Node, list(TargetKind::Node)),
        (TargetKind::Entry, list(TargetKind::Entry)),
    ];
    db.read(move |c| {
        let tx = c.unchecked_transaction()?;
        let mut leaves: HashMap<i64, LeafHit> = HashMap::new();
        for (kind, list) in &lists {
            let col = match kind {
                TargetKind::Node => "node_id",
                TargetKind::Entry => "entry_id",
                // в `lists` вложений нет: листов у них нет
                TargetKind::Attachment => continue,
            };
            let mut st = tx.prepare_cached(&format!(
                "SELECT c.seq, c.id, c.{col}, c.heading_path, c.ordinal FROM chunks c
                 WHERE c.level = 'chunk' AND c.{col} IS NOT NULL
                   AND c.{col} IN (SELECT value FROM json_each(?1))"
            ))?;
            let rows = st.query_map([list], |r| {
                Ok((
                    r.get(0)?,
                    LeafHit {
                        chunk_id: r.get(1)?,
                        target: TargetRef {
                            kind: *kind,
                            id: r.get(2)?,
                        },
                        heading_path: r.get(3)?,
                        ordinal: r.get(4)?,
                        hits: 0,
                    },
                ))
            })?;
            for row in rows {
                let (seq, hit) = row?;
                leaves.insert(seq, hit);
            }
        }
        if leaves.is_empty() {
            return Ok(Vec::new());
        }
        let mut st = tx.prepare_cached("SELECT rowid FROM chunks_fts WHERE chunks_fts MATCH ?1")?;
        for n in needles.iter().take(MAX_TERMS) {
            let Some(fts) = sanitize_fts(n) else {
                continue;
            };
            for seq in st.query_map([fts], |r| r.get::<_, i64>(0))? {
                if let Some(l) = leaves.get_mut(&seq?) {
                    l.hits += 1;
                }
            }
        }
        let mut v: Vec<LeafHit> = leaves.into_values().filter(|l| l.hits > 0).collect();
        v.sort_by(|a, b| a.target.cmp(&b.target).then(a.ordinal.cmp(&b.ordinal)));
        Ok(v)
    })
    .await
}

/// Лист цели фокуса: текст, размер, ключ кэша эмбеддинга и число слов фокуса, найденных FTS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FocusLeaf {
    pub chunk_id: String,
    pub heading_path: String,
    pub ordinal: i64,
    /// `locator` чанка документа (у листов заметки — `None`).
    pub locator: Option<String>,
    pub text: String,
    /// Размер листа счётчиком чанкера (`chunks.token_count`).
    pub token_count: usize,
    /// Ревизия, с которой нарезан лист (у документа — 0).
    pub rev: i64,
    pub embed_key: String,
    /// Сколько слов фокуса (`needles`, как запрос [`sanitize_fts`]) найдено в листе.
    pub hits: usize,
}

/// Листы цели явного фокуса `/read` (M6 §6) по порядку и совпадения слов `needles` (FTS5 по
/// колонкам `text` и `heading_path`, только `rowid` в диапазоне листов цели) — в одной читающей
/// транзакции, как [`leaf_term_hits`]. Узел и запись журнала —
/// листы `level = 'chunk'`, документ вложения (`TargetKind::Attachment`) — его чанки.
pub async fn focus_leaves(
    db: &Db,
    target: TargetRef,
    needles: Vec<String>,
) -> Result<Vec<FocusLeaf>, StoreError> {
    let (col, level) = match target.kind {
        TargetKind::Node => ("node_id", "chunk"),
        TargetKind::Entry => ("entry_id", "chunk"),
        TargetKind::Attachment => ("attachment_id", "attachment"),
    };
    let id = target.id;
    db.read(move |c| {
        let tx = c.unchecked_transaction()?;
        let mut st = tx.prepare_cached(&format!(
            "SELECT seq, id, heading_path, ordinal, locator, text, rev, embed_key, token_count
             FROM chunks
             WHERE {col} = ?1 AND {col} IS NOT NULL AND level = ?2 ORDER BY ordinal"
        ))?;
        let rows = st.query_map(params![id, level], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                FocusLeaf {
                    chunk_id: r.get(1)?,
                    heading_path: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                    ordinal: r.get(3)?,
                    locator: r.get(4)?,
                    text: r.get(5)?,
                    rev: r.get(6)?,
                    embed_key: r.get::<_, Option<String>>(7)?.unwrap_or_default(),
                    token_count: usize::try_from(r.get::<_, i64>(8)?).unwrap_or(0),
                    hits: 0,
                },
            ))
        })?;
        let mut seqs: HashMap<i64, usize> = HashMap::new();
        let mut leaves = Vec::new();
        for row in rows {
            let (seq, l) = row?;
            seqs.insert(seq, leaves.len());
            leaves.push(l);
        }
        if leaves.is_empty() {
            return Ok(leaves);
        }
        // только колонки текста и пути заголовков (не `context_prefix`: он общий у всех листов
        // цели) и только `rowid` листов цели — индекс FTS не проходится целиком
        let (lo, hi) = seqs
            .keys()
            .fold((i64::MAX, i64::MIN), |(a, b), &k| (a.min(k), b.max(k)));
        let mut st = tx.prepare_cached(
            "SELECT rowid FROM chunks_fts WHERE chunks_fts MATCH ?1 AND rowid BETWEEN ?2 AND ?3",
        )?;
        for n in needles.iter().take(MAX_TERMS) {
            let Some(fts) = sanitize_fts(n) else {
                continue;
            };
            let q = format!("{{text heading_path}} : ({fts})");
            for seq in st.query_map(params![q, lo, hi], |r| r.get::<_, i64>(0))? {
                if let Some(&i) = seqs.get(&seq?) {
                    leaves[i].hits += 1;
                }
            }
        }
        Ok(leaves)
    })
    .await
}

/// Тексты соседних листов того же узла: `(предыдущий, следующий)` по `ordinal`
/// (`expand=neighbors`). Нет чанка или он не лист — `(None, None)`.
pub async fn neighbor_leaves(
    db: &Db,
    chunk_id: String,
) -> Result<(Option<String>, Option<String>), StoreError> {
    db.read(move |c| {
        let one = |sql: &str| -> Result<Option<String>, StoreError> {
            let mut st = c.prepare_cached(sql)?;
            let mut rows = st.query([&chunk_id])?;
            Ok(match rows.next()? {
                Some(r) => Some(r.get(0)?),
                None => None,
            })
        };
        let prev = one("SELECT n.text FROM chunks c JOIN chunks n
               ON n.node_id = c.node_id AND n.level = 'chunk' AND n.ordinal < c.ordinal
             WHERE c.id = ?1 AND c.level = 'chunk' ORDER BY n.ordinal DESC LIMIT 1")?;
        let next = one("SELECT n.text FROM chunks c JOIN chunks n
               ON n.node_id = c.node_id AND n.level = 'chunk' AND n.ordinal > c.ordinal
             WHERE c.id = ?1 AND c.level = 'chunk' ORDER BY n.ordinal LIMIT 1")?;
        Ok((prev, next))
    })
    .await
}

/// Weighted RRF по чанкам, L1 заметки — только у целей без найденных листов,
/// лимит на цель, top_k.
fn merge(a: Vec<Cand>, b: Vec<Cand>, top_k: usize) -> Vec<Ranked> {
    let with_leaf: HashSet<TargetRef> = a
        .iter()
        .chain(&b)
        .filter(|(_, _, note, _)| !note)
        .map(|(_, node, _, _)| *node)
        .collect();
    let keep = |c: &Cand| !c.2 || !with_leaf.contains(&c.1);
    let strip = |l: Vec<Cand>| -> Vec<(i64, TargetRef)> {
        l.into_iter()
            .filter(keep)
            .map(|(seq, node, _, _)| (seq, node))
            .collect()
    };
    rrf(strip(a), strip(b), top_k)
}

/// Weighted RRF по чанкам, лимит на цель, top_k.
fn rrf(a: Vec<(i64, TargetRef)>, b: Vec<(i64, TargetRef)>, top_k: usize) -> Vec<Ranked> {
    let mut by_seq: HashMap<i64, (TargetRef, f64, bool)> = HashMap::new();
    for (w, list, is_a) in [(W_BM25, a, true), (W_TRIGRAM, b, false)] {
        for (i, (seq, node)) in list.into_iter().enumerate() {
            let e = by_seq.entry(seq).or_insert((node, 0.0, false));
            e.1 += w / (RRF_K + (i + 1) as f64);
            e.2 |= is_a;
        }
    }
    let mut all: Vec<(i64, (TargetRef, f64, bool))> = by_seq.into_iter().collect();
    all.sort_by(|(x, (_, sx, _)), (y, (_, sy, _))| sy.total_cmp(sx).then(x.cmp(y)));

    let mut per_node: HashMap<TargetRef, usize> = HashMap::new();
    all.into_iter()
        .filter(|(_, (node, _, _))| {
            let n = per_node.entry(*node).or_default();
            *n += 1;
            *n <= PER_NODE_CAP
        })
        .take(top_k)
        .map(|(seq, (_, score, in_bm25))| Ranked {
            seq,
            score,
            in_bm25,
            in_alias: false,
        })
        .collect()
}

/// Шаг 2: текст, метаданные и сниппеты итоговых чанков в порядке `ranked`.
/// `bm25_fts` — запрос канала A, по которому строится `snippet()`;
/// `needles` — подстроки для сниппета trigram-хитов. `snippets: false` (лёгкий поиск,
/// [`LightSearch`]) — сниппеты не строятся, [`FtsHit::snippet`] пуст.
fn fetch_hits(
    c: &Connection,
    ranked: &[Ranked],
    bm25_fts: Option<&str>,
    alias_fts: Option<&str>,
    needles: &[&str],
    snippets: bool,
) -> Result<Vec<FtsHit>, StoreError> {
    if ranked.is_empty() {
        return Ok(Vec::new());
    }
    let seqs: Vec<i64> = ranked.iter().map(|r| r.seq).collect();
    let mut st = c.prepare_cached(&format!(
        "SELECT c.seq, {HIT_COLS}
         FROM json_each(?1) j
         CROSS JOIN chunks c ON c.seq = j.value
         {TARGET_JOIN}"
    ))?;
    let rows = st.query_map([json_ids(&seqs)], |r| {
        Ok((r.get::<_, i64>(0)?, hit_row(r, 1)?))
    })?;
    let mut by_seq: HashMap<i64, FtsHit> = rows.collect::<Result<_, _>>()?;

    let mut found: HashMap<i64, String> = HashMap::new();
    // snippet() требует курсора MATCH, поэтому запрос повторяется одним
    // проходом по совпадениям; `+rowid` не отдаётся FTS5 как ограничение:
    // иначе для каждого rowid из списка MATCH (с раскрытием префиксов)
    // вычисляется заново — на 30 тыс. чанков в 10 раз дольше.
    // Чанк, найденный `bm25`, — сниппет по его запросу; найденный только `alias` — по запросу
    // канала `alias`.
    let a_seqs: Vec<i64> = ranked.iter().filter(|r| r.in_bm25).map(|r| r.seq).collect();
    let al_seqs: Vec<i64> = ranked
        .iter()
        .filter(|r| !r.in_bm25 && r.in_alias)
        .map(|r| r.seq)
        .collect();
    let (ms, me) = (MARK_START.to_string(), MARK_END.to_string());
    for (fts, seqs) in [(bm25_fts, a_seqs), (alias_fts, al_seqs)] {
        let Some(fts) = fts else { continue };
        if !snippets || seqs.is_empty() {
            continue;
        }
        let mut st = c.prepare_cached(&format!(
            "SELECT rowid, snippet(chunks_fts, 0, ?1, ?2, '…', {SNIPPET_TOKENS})
             FROM chunks_fts
             WHERE chunks_fts MATCH ?3 AND +rowid IN (SELECT value FROM json_each(?4))"
        ))?;
        let rows = st.query_map(params![ms, me, fts, json_ids(&seqs)], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
        })?;
        for row in rows {
            let (seq, snip) = row?;
            found.insert(seq, snip);
        }
    }

    Ok(ranked
        .iter()
        .filter_map(|r| {
            let mut h = by_seq.remove(&r.seq)?;
            h.score = r.score;
            if snippets {
                h.snippet = found
                    .remove(&r.seq)
                    .unwrap_or_else(|| text_snippet(&h.text, needles));
            }
            Some(h)
        })
        .collect())
}

/// Символ в нижнем регистре (первый символ `to_lowercase`): индексы символов сохраняются.
fn fold(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

/// Первое вхождение `pat` в `folded` (текст после [`fold`]) без учёта регистра: индекс
/// символа. Текст сворачивается один раз на все подстроки, а не на каждое сравнение.
fn find_ci(folded: &[char], pat: &str) -> Option<usize> {
    let pat: Vec<char> = pat.chars().map(fold).collect();
    if pat.is_empty() || pat.len() > folded.len() {
        return None;
    }
    folded.windows(pat.len()).position(|w| w == pat.as_slice())
}

/// Сниппет из текста: до [`SNIPPET_CHARS`] символов вокруг первого вхождения
/// первой найденной из `needles` подстроки без учёта регистра, вхождение — между
/// маркерами. Ничего не нашлось — начало текста. Режется только по границам символов.
pub fn text_snippet(text: &str, needles: &[&str]) -> String {
    let chars: Vec<char> = text.chars().collect();
    let folded: Vec<char> = chars.iter().copied().map(fold).collect();
    let (start, len) = needles
        .iter()
        .find_map(|n| find_ci(&folded, n).map(|i| (i, n.chars().count())))
        .unwrap_or((0, 0));
    let budget = SNIPPET_CHARS.saturating_sub(len);
    let mut from = start.saturating_sub(budget / 2);
    let to = (start + len + (budget - (start - from))).min(chars.len());
    // остаток бюджета у конца текста отдаётся началу
    from = from.min(start.saturating_sub(budget.saturating_sub(to - (start + len))));

    let mut s = String::new();
    if from > 0 {
        s.push('…');
    }
    s.extend(&chars[from..start]);
    if len > 0 {
        s.push(MARK_START);
        s.extend(&chars[start..start + len]);
        s.push(MARK_END);
    }
    s.extend(&chars[start + len..to]);
    if to < chars.len() {
        s.push('…');
    }
    s
}

/// Запрос [`pending_count`]: условия совпадают с частичными индексами `nodes_pending`
/// (миграция 0006) и `entries_pending` (0008), поэтому считаются только цели в очереди.
/// `INDEXED BY` — с миграцией 0012 (задача 19b M3) планировщик без статистики выбирал
/// `nodes_live_children (space_id=?)`, то есть обход всех живых узлов области.
const PENDING_COUNT_SQL: &str = "SELECT (SELECT count(*) FROM nodes n INDEXED BY nodes_pending
     WHERE n.kind = 'note' AND n.index_state = 'pending' AND n.deleted_at IS NULL
       AND n.space_id IN (SELECT value FROM json_each(?1))
       AND (?2 IS NULL OR n.path = ?2 OR substr(n.path, 1, length(?2) + 1) = ?2 || '/'))
     + (SELECT count(*) FROM entries e
        WHERE e.index_state = 'pending' AND e.deleted_at IS NULL AND ?2 IS NULL
          AND e.space_id IN (SELECT value FROM json_each(?1)))
     + (SELECT count(*) FROM attachment_docs ad
        JOIN nodes n ON n.id = ad.node_id
        JOIN spaces s ON s.id = n.space_id
        WHERE ad.id IN (SELECT id FROM attachment_docs INDEXED BY attachment_docs_pending
                        WHERE extract_state = 'pending' AND deleted_at IS NULL
                        UNION SELECT target_id FROM index_jobs INDEXED BY index_jobs_active
                        WHERE target_kind = 'attachment' AND state IN ('queued', 'running'))
          AND ad.deleted_at IS NULL AND n.deleted_at IS NULL AND s.kind <> 'human'
          AND n.index_state <> 'excluded'
          AND n.space_id IN (SELECT value FROM json_each(?1))
          AND (?2 IS NULL OR n.path = ?2 OR substr(n.path, 1, length(?2) + 1) = ?2 || '/'))";

/// Сколько живых заметок и записей журналов в `space_ids` (и под `path_prefix`, если задан;
/// у записей пути нет — при префиксе они не считаются) ждут векторной индексации
/// (`index_state = 'pending'`) — `pending_count` выдачи поиска. Заметки с `index: false`
/// (`excluded`) не считаются. С M5 — и живые документы вложений живых заметок (кроме Human),
/// ждущие извлечения или задания точек.
pub async fn pending_count(
    db: &Db,
    space_ids: Vec<Id>,
    path_prefix: Option<String>,
) -> Result<i64, StoreError> {
    if space_ids.is_empty() {
        return Ok(0);
    }
    let ids = serde_json::Value::from(space_ids.iter().map(|s| s.to_string()).collect::<Vec<_>>())
        .to_string();
    let prefix = path_prefix
        .as_deref()
        .map(|p| p.trim_end_matches('/'))
        .filter(|p| !p.is_empty())
        .map(str::to_string);
    db.read(move |c| Ok(c.query_row(PENDING_COUNT_SQL, params![ids, prefix], |r| r.get(0))?))
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Термины счёта документов (M8.4): основа — префиксом, пара — рядом, идентификатор —
    /// фразой; кавычка экранируется удвоением, пустой термин — без выражения.
    #[test]
    fn df_term_expr() {
        assert_eq!(DfTerm::Prefix("осн".into()).expr().unwrap(), "\"осн\"*");
        assert_eq!(
            DfTerm::Pair("a".into(), "b\"c".into()).expr().unwrap(),
            "NEAR(\"a\"* \"b\"\"c\"*, 1)"
        );
        assert_eq!(
            DfTerm::Phrase(vec!["crates".into(), "".into(), "lib".into()])
                .expr()
                .unwrap(),
            "\"crates lib\""
        );
        assert!(DfTerm::Prefix(" ".into()).expr().is_none());
        assert!(DfTerm::Phrase(Vec::new()).expr().is_none());
    }

    /// `pending_count` идёт по частичному индексу `nodes_pending`, а не обходом узлов области.
    #[test]
    fn pending_count_uses_partial_index() {
        let c = Connection::open_in_memory().unwrap();
        for m in crate::USER_MIGRATIONS {
            c.execute_batch(m.sql).unwrap();
        }
        let mut st = c
            .prepare(&format!("EXPLAIN QUERY PLAN {PENDING_COUNT_SQL}"))
            .unwrap();
        let plan: Vec<String> = st
            .query_map(params!["[\"x\"]", "a"], |r| r.get::<_, String>(3))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        let plan = plan.join("; ");
        assert!(plan.contains("nodes_pending"), "{plan}");
        assert!(plan.contains("entries_pending"), "{plan}");
        // вложения (задача 10 M5): документы в очереди — по частичному индексу и активным
        // заданиям, а не обходом всех документов области
        assert!(plan.contains("attachment_docs_pending"), "{plan}");
        assert!(plan.contains("index_jobs_active"), "{plan}");
        assert!(!plan.contains("SCAN ad"), "{plan}");
    }

    /// Проверка «есть ли чанки вложений в области» (prefetch вложений поиска) идёт от заметок
    /// области (`nodes_live_path`), а не обходом всех чанков вложений базы (задача 10 M5).
    #[test]
    fn has_attachment_chunks_walks_space_nodes() {
        let c = Connection::open_in_memory().unwrap();
        for m in crate::USER_MIGRATIONS {
            c.execute_batch(m.sql).unwrap();
        }
        let sql = crate::attachments::HAS_ATTACHMENT_CHUNKS_SQL;
        let mut st = c.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
        let plan: Vec<String> = st
            .query_map(params!["[\"x\"]"], |r| r.get::<_, String>(3))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        let plan = plan.join("; ");
        assert!(plan.contains("nodes_live_path"), "{plan}");
        assert!(
            plan.contains("chunks_attachment (attachment_id=?)"),
            "{plan}"
        );
        assert!(!plan.contains("SCAN c"), "{plan}");
        // предварительная проверка: база без чанков вложений — 0 без обхода заметок
        assert!(
            plan.contains("SEARCH chunks USING COVERING INDEX chunks_attachment (attachment_id>?)"),
            "{plan}"
        );
        c.execute_batch(
            "INSERT INTO spaces (id, kind, name, created_at) VALUES ('x', 'knowledge', 'x', 't');
             INSERT INTO nodes (id, space_id, kind, name, path, index_state, created_at, updated_at)
               VALUES ('n1', 'x', 'note', 'n', 'n', 'indexed', 't', 't');",
        )
        .unwrap();
        let has = |c: &Connection| -> i64 { c.query_row(sql, ["[\"x\"]"], |r| r.get(0)).unwrap() };
        assert_eq!(has(&c), 0);
        c.execute_batch(
            "PRAGMA foreign_keys = OFF;
             INSERT INTO attachment_docs (id, node_id, blob_sha256, filename, extract_state, created_at)
               VALUES ('d1', 'n1', 'b', 'f.pdf', 'done', 't');
             INSERT INTO chunks (id, node_id, rev, level, ordinal, text, context_prefix, token_count,
                                 text_hash, attachment_id, locator)
               VALUES ('c1', 'n1', 1, 'attachment', 0, 'x', '', 1, 'h', 'd1', 'page:1');",
        )
        .unwrap();
        assert_eq!(has(&c), 1);
    }

    /// Замер задачи 10 M5 (журнал этапа): `pending_count` и проверка «есть ли чанки вложений в
    /// области» (`has_attachment_chunks`, prefetch вложений поиска) на базе с `docs` документами
    /// вложений по 10 чанков в пространстве A и без них в пространстве B. Печатает время запроса
    /// (медиана 9 повторов). `cargo test -p zam-store --release -- --ignored --nocapture
    /// attachment_queries_scale`.
    #[test]
    #[ignore = "замер, вручную"]
    fn attachment_queries_scale() {
        use std::time::Instant;
        for docs in [1_000u32, 10_000, 100_000] {
            let c = Connection::open_in_memory().unwrap();
            for m in crate::USER_MIGRATIONS {
                c.execute_batch(m.sql).unwrap();
            }
            let t = "2026-11-02T00:00:00.000000Z";
            c.execute_batch(&format!(
                "PRAGMA foreign_keys = OFF;
                 INSERT INTO spaces (id, kind, name, created_at) VALUES ('A', 'knowledge', 'A', '{t}'),
                   ('B', 'solution', 'B', '{t}'), ('C', 'solution', 'C', '{t}');
                 WITH RECURSIVE s(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM s WHERE i < {docs})
                 INSERT INTO nodes (id, space_id, kind, name, path, index_state, created_at, updated_at)
                   SELECT 'cn' || i, 'C', 'note', 'cn' || i, 'c/n' || i, 'indexed', '{t}', '{t}'
                   FROM s;
                 WITH RECURSIVE s(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM s WHERE i < {docs})
                 INSERT INTO nodes (id, space_id, kind, name, path, index_state, created_at, updated_at)
                   SELECT 'n' || i, CASE WHEN i % 100 = 0 THEN 'B' ELSE 'A' END, 'note', 'n' || i,
                          'p/n' || i, 'indexed', '{t}', '{t}' FROM s;
                 WITH RECURSIVE s(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM s WHERE i < {docs})
                 INSERT INTO blobs (sha256, size, created_at) SELECT 'b' || i, 1, '{t}' FROM s;
                 WITH RECURSIVE s(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM s WHERE i < {docs})
                 INSERT INTO attachment_docs (id, node_id, blob_sha256, filename, extract_state,
                                              created_at)
                   SELECT 'd' || i, 'n' || (CASE WHEN i % 100 = 0 THEN i + 1 ELSE i END), 'b' || i,
                          'f.pdf', 'done', '{t}' FROM s;
                 WITH RECURSIVE s(i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM s WHERE i < {docs} * 10 - 1)
                 INSERT INTO chunks (id, node_id, rev, level, ordinal, text, context_prefix,
                                     token_count, text_hash, attachment_id, locator)
                   SELECT 'c' || i, 'n' || (i / 10 + 1 + CASE WHEN (i / 10 + 1) % 100 = 0 THEN 1 ELSE 0 END),
                          1, 'attachment', i % 10, 'x', '', 1, 'h', 'd' || (i / 10 + 1), 'page:1'
                   FROM s;"
            ))
            .unwrap();
            let time = |sql: &str, p: &[&dyn rusqlite::ToSql]| {
                let mut ms: Vec<f64> = (0..9)
                    .map(|_| {
                        let t0 = Instant::now();
                        let _: i64 = c.query_row(sql, p, |r| r.get(0)).unwrap();
                        t0.elapsed().as_secs_f64() * 1000.0
                    })
                    .collect();
                ms.sort_by(f64::total_cmp);
                ms[4]
            };
            let none: Option<String> = None;
            let sp = |x: &str| format!("[\"{x}\"]");
            let (a, b, cc) = (sp("A"), sp("B"), sp("C"));
            let has = crate::attachments::HAS_ATTACHMENT_CHUNKS_SQL;
            println!(
                "docs {docs}: pending_count A {:.2} мс, B {:.2} мс, C {:.2} мс; has_attachment_chunks A {:.3} мс, B {:.2} мс, C {:.2} мс",
                time(PENDING_COUNT_SQL, &[&a, &none]),
                time(PENDING_COUNT_SQL, &[&b, &none]),
                time(PENDING_COUNT_SQL, &[&cc, &none]),
                time(has, &[&a]),
                time(has, &[&b]),
                time(has, &[&cc]),
            );
        }
        // база без вложений вовсе (частый случай): 100 тыс. заметок одной области
        let c = Connection::open_in_memory().unwrap();
        for m in crate::USER_MIGRATIONS {
            c.execute_batch(m.sql).unwrap();
        }
        let t = "2026-11-02T00:00:00.000000Z";
        c.execute_batch(&format!(
            "PRAGMA foreign_keys = OFF;
             INSERT INTO spaces (id, kind, name, created_at) VALUES ('A', 'knowledge', 'A', '{t}');
             WITH RECURSIVE s(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM s WHERE i < 100000)
             INSERT INTO nodes (id, space_id, kind, name, path, index_state, created_at, updated_at)
               SELECT 'n' || i, 'A', 'note', 'n' || i, 'p/n' || i, 'indexed', '{t}', '{t}' FROM s;"
        ))
        .unwrap();
        let mut ms: Vec<f64> = (0..9)
            .map(|_| {
                let t0 = Instant::now();
                let _: i64 = c
                    .query_row(
                        crate::attachments::HAS_ATTACHMENT_CHUNKS_SQL,
                        ["[\"A\"]"],
                        |r| r.get(0),
                    )
                    .unwrap();
                t0.elapsed().as_secs_f64() * 1000.0
            })
            .collect();
        ms.sort_by(f64::total_cmp);
        println!(
            "без вложений, 100 тыс. заметок: has_attachment_chunks {:.3} мс",
            ms[4]
        );
    }

    #[test]
    fn identifier_detection() {
        assert_eq!(
            identifiers("настройка (core.autocrlf), a_b src/main x-y a:b v42 abc 123 ab. 12"),
            vec![
                "core.autocrlf",
                "a_b",
                "src/main",
                "x-y",
                "a:b",
                "v42",
                "123"
            ]
        );
        for s in ["скрипт bash", "a.", "12", "просто слова", "...", "«ab.»"] {
            assert!(identifiers(s).is_empty(), "{s}");
        }
    }

    #[test]
    fn short_terms_are_exact() {
        assert_eq!(sanitize_fts("в с a").as_deref(), Some(r#""в" "с" "a""#));
        assert_eq!(
            sanitize_fts("файл в git").as_deref(),
            Some(r#""файл"* "в" "git"*"#)
        );
        // символы, а не байты: «ёж» — 2 символа (4 байта)
        assert_eq!(sanitize_fts("ёж").as_deref(), Some(r#""ёж""#));
        assert_eq!(
            sanitize_fts_any("ab cde").as_deref(),
            Some(r#""ab" OR "cde"*"#)
        );
    }

    #[test]
    fn trigram_query_by_identifiers_or_phrase() {
        assert_eq!(
            trigram_query("настройка mygit.core и a\"b.c", false),
            Some((
                r#""mygit.core" OR "a""b.c""#.to_string(),
                vec![Cow::from("mygit.core"), Cow::from("a\"b.c")]
            ))
        );
        // без идентификаторов — фраза, только при пустом bm25
        assert_eq!(trigram_query(" просто слова ", false), None);
        assert_eq!(
            trigram_query(" просто слова ", true),
            Some((
                r#""просто слова""#.to_string(),
                vec![Cow::from("просто слова")]
            ))
        );
        assert_eq!(trigram_query("ab", true), None);
    }

    #[test]
    fn snippet_window() {
        let m = |s: &str| format!("{MARK_START}{s}{MARK_END}");
        assert_eq!(
            text_snippet("Hello World", &["WORLD"]),
            format!("Hello {}", m("World"))
        );
        assert_eq!(text_snippet("abc", &["zzz"]), "abc");
        // первая найденная подстрока из списка
        assert_eq!(
            text_snippet("a.b c.d", &["x.y", "C.D"]),
            format!("a.b {}", m("c.d"))
        );
        let long = "я".repeat(500);
        let s = text_snippet(&format!("{long}КЛЮЧ{long}"), &["ключ"]);
        assert!(s.starts_with('…') && s.ends_with('…'));
        assert!(s.contains(&m("КЛЮЧ")));
        assert_eq!(s.chars().count(), SNIPPET_CHARS + 4);
        // у конца текста окно сдвигается влево
        let s = text_snippet(&format!("{long}ключ"), &["ключ"]);
        assert_eq!(s.chars().count(), 1 + SNIPPET_CHARS + 2);
        assert!(s.ends_with(MARK_END));
    }

    #[test]
    fn alias_query_replaces_words_with_groups() {
        let g = |start, len, with: &[&str]| AliasGroup {
            start,
            len,
            with: with.iter().map(|s| s.to_string()).collect(),
        };
        // слово → группа «слово OR имя OR псевдоним»; короткий псевдоним — точным словом
        let groups = [g(1, 1, &["Выжимка", "db", "кэш выжимок"])];
        assert_eq!(
            alias_fts("про summary тут", &groups, " AND ").as_deref(),
            Some(r#""про"* AND ("summary"* OR "Выжимка"* OR "db" OR "кэш выжимок"*) AND "тут"*"#)
        );
        assert_eq!(
            alias_fts("про summary", &groups, " OR ").as_deref(),
            Some(r#""про"* OR ("summary"* OR "Выжимка"* OR "db" OR "кэш выжимок"*)"#)
        );
        // многословное совпадение заменяет несколько слов одной группой
        let groups = [g(0, 2, &["Кэш"])];
        assert_eq!(
            alias_fts("summary cache тут", &groups, " AND ").as_deref(),
            Some(r#"("summary cache"* OR "Кэш"*) AND "тут"*"#)
        );
        // группа за пределами запроса и повтор альтернативы
        assert_eq!(
            alias_fts("a", &[g(5, 1, &["x"])], " AND ").as_deref(),
            Some(r#""a""#)
        );
        assert_eq!(
            alias_fts("слово", &[g(0, 1, &["Слово"])], " AND ").as_deref(),
            Some(r#"("слово"*)"#)
        );
        assert_eq!(alias_fts("—", &groups, " AND "), None);
        // префикс - по последнему слову фразы, а не по длине всей фразы
        let groups = [g(0, 1, &["Plan B", "Q&A", "db", "Plan Bar"])];
        assert_eq!(
            alias_fts("x", &groups, " AND ").as_deref(),
            Some(r#"("x" OR "Plan B" OR "Q A" OR "db" OR "Plan Bar"*)"#)
        );
    }

    /// M7.5 §8.1 п. 2 (Н1): служебные слова (`zam_core::text::is_stop_word`, без учёта регистра)
    /// не идут в строгий, ослабленный запросы `bm25` и в `alias`, если в запросе есть другое слово.
    #[test]
    fn fts_query_drops_stop_words_when_others_remain() {
        let q = "Как запустить полный прогон тестов с моделями";
        // «с» в стоп-список не входит (короткие слова потребители отбрасывают сами) — остаётся
        assert_eq!(
            fts_terms(q, true),
            ["запустить", "полный", "прогон", "тестов", "с", "моделями"]
        );
        assert_eq!(
            fts_query(q, " ", true).as_deref(),
            Some(r#""запустить"* "полный"* "прогон"* "тестов"* "с" "моделями"*"#)
        );
        assert_eq!(
            fts_query("what is the cache for", " OR ", true).as_deref(),
            Some(r#""is" OR "cache"*"#)
        );
        // alias: индексы групп — по словам запроса со служебными, служебное вне группы выпадает
        let groups = [AliasGroup {
            start: 2,
            len: 1,
            with: vec!["Выжимка".into()],
        }];
        assert_eq!(
            alias_fts_with("как файл summary для", &groups, " AND ", true, &[]).as_deref(),
            Some(r#""файл"* AND ("summary"* OR "Выжимка"*)"#)
        );
        // служебное слово внутри группы остаётся: группа — совпавший термин словаря
        let groups = [AliasGroup {
            start: 0,
            len: 2,
            with: vec!["Кэш".into()],
        }];
        assert_eq!(
            alias_fts_with("the cache файл", &groups, " AND ", true, &[]).as_deref(),
            Some(r#"("the cache"* OR "Кэш"*) AND "файл"*"#)
        );
    }

    /// Запрос только из служебных слов — как прежде, целиком (иначе он не нашёл бы ничего).
    #[test]
    fn fts_query_keeps_stop_word_only_query() {
        assert_eq!(fts_terms("как для the", true), ["как", "для", "the"]);
        assert_eq!(
            fts_query("Как для THE", " ", true).as_deref(),
            Some(r#""Как"* "для"* "THE"*"#)
        );
        assert_eq!(fts_query("—", " ", true), None);
        let groups = [AliasGroup {
            start: 0,
            len: 1,
            with: vec!["x".into()],
        }];
        assert_eq!(
            alias_fts_with("как для", &groups, " OR ", true, &[]).as_deref(),
            Some(r#"("как"* OR "x") OR "для"*"#)
        );
    }

    /// `search.fts_stop_words = true` (служебные слова в запросе) — строки FTS5 побайтово как у
    /// 0.0.17: эталоны ниже сняты с кода 0.0.17 (`join_terms`, `alias_fts` без флага).
    #[test]
    fn fts_stop_words_true_byte_equal_017() {
        let q = "Как запустить полный прогон тестов с моделями";
        assert_eq!(fts_terms(q, false), query_terms(q));
        assert_eq!(
            fts_query(q, " ", false).as_deref(),
            Some(r#""Как"* "запустить"* "полный"* "прогон"* "тестов"* "с" "моделями"*"#)
        );
        assert_eq!(
            fts_query("what is the cache for", " OR ", false).as_deref(),
            Some(r#""what"* OR "is" OR "the"* OR "cache"* OR "for"*"#)
        );
        assert_eq!(fts_query(q, " ", false), sanitize_fts(q));
        assert_eq!(fts_query(q, " OR ", false), sanitize_fts_any(q));
        let groups = [AliasGroup {
            start: 2,
            len: 1,
            with: vec!["Выжимка".into()],
        }];
        assert_eq!(
            alias_fts_with("как файл summary для", &groups, " AND ", false, &[]).as_deref(),
            Some(r#""как"* AND "файл"* AND ("summary"* OR "Выжимка"*) AND "для"*"#)
        );
        assert_eq!(
            alias_fts_with("как файл summary для", &groups, " AND ", false, &[]),
            alias_fts("как файл summary для", &groups, " AND ")
        );
        // предел слов — тот же: первые MAX_TERMS
        let long: String = (0..40).map(|i| format!("w{i} ")).collect();
        assert_eq!(fts_terms(&long, false).len(), MAX_TERMS);
        assert_eq!(fts_terms(&long, true).len(), MAX_TERMS);
    }

    // ---------- даты в FTS (M7.5 §8.4) ----------

    /// База в памяти со схемой пользователя: пространство Knowledge и по заметке с одним листом на
    /// текст `texts`; `(соединение, пространство, seq листов по порядку)`.
    fn fts_world(texts: &[&str]) -> (Connection, Id, Vec<i64>) {
        let c = Connection::open_in_memory().unwrap();
        for m in crate::USER_MIGRATIONS {
            c.execute_batch(m.sql).unwrap();
        }
        let space = Id::new();
        c.execute(
            "INSERT INTO spaces (id, kind, name, created_at) VALUES (?1, 'knowledge', 'k', 't')",
            params![space],
        )
        .unwrap();
        let mut seqs = Vec::new();
        for (i, t) in texts.iter().enumerate() {
            let node = Id::new();
            c.execute(
                "INSERT INTO nodes (id, space_id, kind, name, path, index_state, created_at,
                   updated_at) VALUES (?1, ?2, 'note', ?3, ?3, 'indexed', 't', 't')",
                params![node, space, format!("n{i}")],
            )
            .unwrap();
            c.execute(
                "INSERT INTO chunks (id, node_id, rev, level, ordinal, text, context_prefix,
                   token_count, text_hash) VALUES (?1, ?2, 1, 'chunk', 0, ?3, '', 1, 'h')",
                params![format!("c{i}"), node, t],
            )
            .unwrap();
            seqs.push(c.last_insert_rowid());
        }
        (c, space, seqs)
    }

    /// Канал `bm25` (строгий, при пустом — ослабленный) по запросу `q`: seq листов и признак
    /// ослабленного запроса.
    fn bm25_seqs(c: &Connection, space: Id, q: &str) -> (Vec<i64>, bool) {
        let t = TargetFilter::default().args();
        let ch = run_channels(c, q, None, &[space], &t, &[], None, false, false).unwrap();
        (ch.a.iter().map(|x| x.0).collect(), ch.relaxed)
    }

    /// M7.5 §8.4 п. 1–2: `ДД.ММ.ГГГГ`, `Д.М.ГГГГ`, `ГГГГ-ММ-ДД` — даты с проверкой календаря
    /// (`31.02.2021` — нет, `29.02.2024` — да); `/`, двузначный год, ISO без ведущих нулей и токен
    /// со словом — нет; номер первого слова — среди всех слов запроса; не больше четырёх; формы —
    /// ISO, `ДД ММ ГГГГ` и `Д М ГГГГ` (если отличается).
    #[test]
    fn date_forms_parsed() {
        let d = query_dates("отчёт за 15.03.2021, затем (2021-03-05) и 5.3.2021.");
        let ymdw: Vec<_> = d.iter().map(|d| (d.year, d.month, d.day, d.word)).collect();
        // слова: отчёт 0, за 1, 15 2, 03 3, 2021 4, затем 5, 2021 6, 03 7, 05 8, и 9, 5 10
        assert_eq!(ymdw, [(2021, 3, 15, 2), (2021, 3, 5, 6), (2021, 3, 5, 10)]);
        assert_eq!(d[0].phrases(), ["2021 03 15", "15 03 2021", "15 3 2021"]);
        assert_eq!(d[0].literals(), ["2021-03-15", "15.03.2021", "15.3.2021"]);
        assert_eq!(
            d[0].group(),
            r#"("2021 03 15" OR "15 03 2021" OR "15 3 2021")"#
        );
        assert_eq!(d[1].phrases(), ["2021 03 05", "05 03 2021", "5 3 2021"]);
        assert_eq!(d[1].literals(), ["2021-03-05", "05.03.2021", "5.3.2021"]);
        // без ведущих нулей форма та же — две
        let nov = query_dates("12.11.2021");
        assert_eq!(nov[0].phrases(), ["2021 11 12", "12 11 2021"]);
        assert_eq!(nov[0].literals(), ["2021-11-12", "12.11.2021"]);
        assert_eq!(query_dates("29.02.2024").len(), 1, "високосный");
        for not in [
            "31.02.2021",
            "29.02.2021",
            "32.01.2021",
            "15.13.2021",
            "15/03/2021",
            "15.03.21",
            "2021-3-15",
            "2021.03.15",
            "15-03-2021",
            "1.1.20210",
            "v15.03.2021",
            "15.03.2021г",
            "１５.03.2021",
        ] {
            assert!(query_dates(not).is_empty(), "{not}");
        }
        let many = "01.01.2021 02.01.2021 03.01.2021 04.01.2021 05.01.2021";
        assert_eq!(query_dates(many).len(), DATES_MAX);
    }

    /// M7.5 §8.4: ISO в запросе находит дату с точками и без ведущих нулей.
    #[test]
    fn fts_date_iso_finds_dotted() {
        let (c, sp, s) = fts_world(&[
            "Совещание перенесли на 15.03.2021 из-за поставки.",
            "Сдача пилота 5.3.2021, приёмка стенда.",
            "Прочее.",
        ]);
        assert_eq!(bm25_seqs(&c, sp, "2021-03-15"), (vec![s[0]], false));
        assert_eq!(bm25_seqs(&c, sp, "совещание 2021-03-15").0, [s[0]]);
        assert_eq!(bm25_seqs(&c, sp, "2021-03-05"), (vec![s[1]], false));
    }

    /// M7.5 §8.4: дата с точками (с ведущими нулями и без) находит ISO.
    #[test]
    fn fts_date_dotted_finds_iso() {
        let (c, sp, s) = fts_world(&["Выпуск прошёл 2021-03-05 после приёмки.", "Прочее за 2021."]);
        for q in ["05.03.2021", "5.3.2021", "выпуск 05.03.2021"] {
            assert_eq!(bm25_seqs(&c, sp, q).0, [s[0]], "{q}");
        }
    }

    /// M7.5 §8.4 п. 3: строгий запрос с датой — группа фраз (через `AND`), а не три слова без
    /// порядка: числа даты вразброс («15 строк 03 раза за 2021») не находятся; запрос из одной даты
    /// — одна часть, без ослабленного; ослабленный — «слово OR группа»; `alias` — та же группа.
    #[test]
    fn fts_date_not_scattered_numbers() {
        let scattered = "За 2021 год 15 строк и 03 раза.";
        let (c, sp, s) = fts_world(&[scattered, "Встреча 15.03.2021 в зале."]);
        // 0.0.17: строгий `"15" "03" "2021"*` находил оба листа (числа вразброс — тоже)
        let old = sanitize_fts("15.03.2021").unwrap();
        assert_eq!(old, r#""15" "03" "2021"*"#);
        let t = TargetFilter::default().args();
        let found = run_channel(&c, Channel::Bm25, &old, None, &[sp], &t, None).unwrap();
        let mut found: Vec<i64> = found.iter().map(|x| x.0).collect();
        found.sort_unstable();
        assert_eq!(found, s, "0.0.17 — и разбросанные числа");
        assert_eq!(bm25_seqs(&c, sp, "15.03.2021"), (vec![s[1]], false));
        let (c, sp, _) = fts_world(&[scattered]);
        assert_eq!(bm25_seqs(&c, sp, "15.03.2021"), (vec![], false));
        assert_eq!(bm25_seqs(&c, sp, "собрание 15.03.2021"), (vec![], true));
        let q = "Встреча как 15.03.2021";
        let dates = query_dates(q);
        assert_eq!(
            fts_query_dated(q, " ", false, &dates).as_deref(),
            Some(r#""Встреча"* AND "как"* AND ("2021 03 15" OR "15 03 2021" OR "15 3 2021")"#)
        );
        assert_eq!(
            fts_query_dated(q, " OR ", true, &dates).as_deref(),
            Some(r#""Встреча"* OR ("2021 03 15" OR "15 03 2021" OR "15 3 2021")"#)
        );
        assert_eq!(fts_parts(q, false, &dates).len(), 3);
        let groups = [AliasGroup {
            start: 0,
            len: 1,
            with: vec!["Собрание".into()],
        }];
        assert_eq!(
            alias_fts_with(q, &groups, " AND ", true, &dates).as_deref(),
            Some(
                r#"("Встреча"* OR "Собрание"*) AND ("2021 03 15" OR "15 03 2021" OR "15 3 2021")"#
            )
        );
        // дата за пределом 32 слов — вне запроса целиком (слова до неё — как прежде)
        let long = format!("{}15.03.2021", "w ".repeat(30));
        let dates = query_dates(&long);
        assert_eq!(dates.len(), 1);
        assert_eq!(fts_parts(&long, false, &dates).len(), 30);
    }

    /// M7.5 §8.4 п. 3: trigram — каждая форма даты с её разделителями альтернативой
    /// идентификатора; подсветка — все формы сразу за датой запроса.
    #[test]
    fn trigram_date_alternatives() {
        let (fts, needles) = trigram_query("отчёт 15.03.2021", false).unwrap();
        assert_eq!(fts, r#""15.03.2021" OR "2021-03-15" OR "15.3.2021""#);
        assert_eq!(needles, ["15.03.2021", "2021-03-15", "15.3.2021"]);
        let (fts, _) = trigram_query("2021-11-12 core.autocrlf", true).unwrap();
        assert_eq!(fts, r#""2021-11-12" OR "12.11.2021" OR "core.autocrlf""#);
        assert_eq!(
            query_needles("отчёт 5.3.2021"),
            ["5.3.2021", "2021-03-05", "05.03.2021", "отчёт", "2021"]
        );
        let (c, sp, s) = fts_world(&[
            "Ведомость 2021-03-15 закрыта.",
            "Ведомость 15.3.2021 закрыта.",
        ]);
        let t = TargetFilter::default().args();
        let ch = run_channels(&c, "15.03.2021", None, &[sp], &t, &[], None, false, false).unwrap();
        let mut tri: Vec<i64> = ch.b.iter().map(|x| x.0).collect();
        tri.sort_unstable();
        assert_eq!(tri, s);
        // сниппет trigram-хита — по любой форме
        assert!(
            text_snippet(
                "Ведомость 2021-03-15 закрыта.",
                &ch.needles.iter().map(AsRef::as_ref).collect::<Vec<&str>>()
            )
            .contains(MARK_START)
        );
    }

    /// M7.5 §8.4 п. 3: запрос без даты (числа, версии, `/`, двузначный год, не дата календаря) —
    /// строки FTS5 строгого, ослабленного, `alias`, trigram и подсветки побайтово как у 0.0.17
    /// (эталоны — выход кода 0.0.17).
    #[test]
    fn fts_query_without_dates_unchanged() {
        let groups = [AliasGroup {
            start: 0,
            len: 1,
            with: vec!["Выжимка".into()],
        }];
        for q in [
            "Как запустить полный прогон тестов с моделями",
            "версия 0.0.17 от 15 03 2021",
            "15/03/2021 и 15.03.21",
            "31.02.2021 не дата",
            "core.autocrlf LNK1104 2021-3-15",
            "a",
        ] {
            assert!(query_dates(q).is_empty(), "{q}");
            for drop in [false, true] {
                for sep in [" ", " OR "] {
                    assert_eq!(fts_query_dated(q, sep, drop, &[]), fts_query(q, sep, drop));
                }
                assert_eq!(fts_parts(q, drop, &[]).len(), fts_terms(q, drop).len());
            }
            assert_eq!(
                alias_fts_with(q, &groups, " AND ", false, &[]),
                alias_fts(q, &groups, " AND ")
            );
            // trigram 0.0.17: идентификаторы через OR (с повторами), без них — фраза
            let ids = identifiers(q);
            let old = if ids.is_empty() {
                (q.trim().chars().count() >= MIN_PREFIX_CHARS).then(|| quote(q.trim()))
            } else {
                Some(
                    ids.iter()
                        .map(|t| quote(t))
                        .collect::<Vec<_>>()
                        .join(" OR "),
                )
            };
            assert_eq!(trigram_query(q, true).map(|x| x.0), old, "{q}");
        }
        assert_eq!(
            fts_query_dated("версия 0.0.17 от 15 03 2021", " ", false, &[]).as_deref(),
            Some(r#""версия"* "0" "0" "17" "от" "15" "03" "2021"*"#)
        );
        assert_eq!(query_needles("версия 0.0.17"), ["0.0.17", "версия"]);
        assert_eq!(
            trigram_query("a.b a.b", false).map(|x| x.0).as_deref(),
            Some(r#""a.b" OR "a.b""#)
        );
    }
}
