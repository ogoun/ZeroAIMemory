//! Автообновление `zam` при старте сессии агента (M8.9 §6.3).
//!
//! - **Запуск** ([`maybe_spawn`]) — хук `session-start` после дайджеста, когда все его запросы
//!   уже прошли. Условия по порядку цены (частый путь «сервер не новее» — без обращений к диску):
//!   1. версия сервера — `X-Zam-Version` ответов этого процесса
//!      ([`client::server_version_seen`]); ответов не было (офлайн) — не запускать;
//!   2. она новее своей ([`client::client_version`]; [`super::newer_version`]);
//!   3. не сборка разработчика ([`super::is_dev_build`]; `--force` автозапуск не передаёт) — до
//!      чтения конфигурации (M8.10 §11, D57): хук из каталога сборки не пишет в `hooks.log`
//!      ничего о настройке автообновления;
//!   4. автообновление не выключено ([`auto_enabled`]: `ZAM_AUTO_UPDATE` = `0 | false | no |
//!      off` или `[update] auto = false` в `~/.zeroaimemory/config.toml` — любой из двух);
//!   5. для этой платформы сборки `zam` выпускаются ([`super::platform_released`]); не
//!      выпускаются (macOS, arm64 — `PLATFORM = unknown`) — без запуска и без строки человеку
//!      (фону нечего ставить), строка в `hooks.log` — не чаще раза в сутки
//!      ([`state::unreleased_note_due`]);
//!   6. замок `update.lock` свободен ([`state::try_lock`]); занят — идёт обновление другой
//!      сессии, молча и без траты попытки; не открывается — строка в `hooks.log`;
//!   7. адрес сервера известен ([`Env::server_url`] — тот же поиск, что у клиента хука);
//!   8. попытка на эту версию — не чаще раза в час ([`state::attempt_due`]: проверка и отметка
//!      одним вызовом, непосредственно перед запуском; отметку не записать — строка в
//!      `hooks.log`).
//!
//!   Замок из п. 6 держится до отметки п. 8 и отпускается перед запуском (фон берёт его сам):
//!   два старта разом — один запуск, второй видит замок занятым или отметку первого (ревью T6).
//!
//!   Запуск — `<current_exe> update --background` отсоединённым процессом в `env.cwd`
//!   ([`crate::cmd::hook::procs::spawn_detached`], как `zam code sync --background`) с адресом
//!   сервера в окружении `ZAM_URL` (не в командной строке: адрес может содержать имя и пароль, а
//!   командную строку видят другие пользователи машины): фон обращается к тому же серверу, чью
//!   версию видел хук; токен не передаётся (обновлению он не нужен). Бюджет — ≤ 10 мс к хуку (как
//!   у карты кода); время по частям (проверки, отметка попытки, создание процесса) — строкой в
//!   `hooks.log`. Fail-open: любая ошибка — строка в `hooks.log`, хук продолжает работу. Уборку
//!   `zam.old*.exe` и брошенных загрузок прошлых обновлений делает сам фон (`zam update` доходит
//!   до `/health`).
//! - **Итог человеку** ([`pending_note`], [`mark_reported`]): `update.json` с `reported: false`
//!   (его пишет только фоновый запуск) → строка один раз — «ZeroAIMemory: zam обновлён до Y» или
//!   «ZeroAIMemory: не удалось обновить zam до Y (<класс причины>) — zam update» (класс —
//!   [`super::ErrorClass`] из поля `class` итога, у записи прежней версии — по тексту причины:
//!   сеть, сервер, контрольная сумма, версия, замена файла, прочее; полный текст — в
//!   `update.json`). Куда строка идёт, решает `session_start` (Claude Code — `systemMessage`,
//!   Codex и Kimi Code — строка дайджеста); `reported = true` пишется после того, как вывод хука
//!   записан (M8.10 §11, D50: колбэк `output::on_emitted`; у Kimi — после записи в очередь), и
//!   только поверх того же итога под замком — итог, записанный фоном после показа, не теряется
//!   **[решение исполнителя M8.9]**. M8.10 §11: отказ той же причины, что уже показан, —
//!   строка не чаще раза в сутки ([`SAME_REASON_SECS`], D53); каждый показ считается полем
//!   `shown`, и после [`SHOWN_MAX`] показов строки нет, даже если отметка «показан» так и не
//!   записалась (D54).
//!
//! Тестовый шов (решение контроллера задачи 6): [`maybe_spawn_with`] получает версии, платформу,
//! путь exe, значение `ZAM_AUTO_UPDATE`, время и запускатель параметрами; публичная
//! [`maybe_spawn`] передаёт настоящие (запускатель — `procs::spawn_detached`). Тесты процессом
//! `zam` из `target/debug` до запуска не доходят: это сборка разработчика.
use std::ffi::OsStr;
use std::path::Path;
use std::time::{Duration, Instant};

use zam_core::AUTO_UPDATE_ENV;

use super::state::{self, UpdateRecord};
use crate::client;
use crate::cmd::hook::Env;
use crate::locate;

/// Начало строк `hooks.log` автообновления.
const LOG: &str = "обновление zam";
/// Показов строки итога без отметки «показан» — не больше (M8.10 §11, D54).
pub const SHOWN_MAX: u32 = 3;
/// Строка об отказе той же причины, что уже показан, — не чаще, с (D53).
pub const SAME_REASON_SECS: u64 = 24 * 3600;

/// Что решение о запуске берёт у процесса хука (шов тестов, см. модуль).
struct Inputs<'a> {
    /// Версия сервера из `X-Zam-Version` ответов этого процесса; офлайн — `None`.
    seen: Option<&'a str>,
    /// Своя версия.
    own: &'a str,
    /// Платформа сборки (`zam_core::version::PLATFORM`).
    platform: &'a str,
    /// Путь этого `zam`.
    exe: &'a Path,
    /// Значение `ZAM_AUTO_UPDATE`.
    var: Option<&'a str>,
    /// Секунды Unix.
    now: u64,
    /// Начало отсчёта времени запуска.
    started: Instant,
}

/// Запуск фонового обновления из хука `session-start`, если пора (см. модуль); `true` — процесс
/// запущен. Хук его не ждёт; ошибки — в `hooks.log`.
pub fn maybe_spawn(env: &Env) -> bool {
    let started = Instant::now();
    let Some(seen) = client::server_version_seen() else {
        return false;
    };
    let own = client::client_version();
    // частый путь — сервер не новее: без пути exe, окружения и диска
    if super::newer_version(&seen, own).is_none() {
        return false;
    }
    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(e) => {
            env.log(&format!("{LOG}: путь к этому zam неизвестен: {e}"));
            return false;
        }
    };
    let var = std::env::var(AUTO_UPDATE_ENV).ok();
    let i = Inputs {
        seen: Some(&seen),
        own,
        platform: zam_core::version::PLATFORM,
        exe: &exe,
        var: var.as_deref(),
        now: crate::cmd::hook::tasks::now_secs(),
        started,
    };
    maybe_spawn_with(env, &i, crate::cmd::hook::procs::spawn_detached)
}

/// [`maybe_spawn`] со входами `i` и запускателем `spawn(exe, args, cwd, vars)` — как
/// [`crate::cmd::hook::procs::spawn_detached`].
fn maybe_spawn_with(
    env: &Env,
    i: &Inputs<'_>,
    spawn: impl FnOnce(&Path, &[&OsStr], &Path, &[(&str, &OsStr)]) -> std::io::Result<()>,
) -> bool {
    let Some(seen) = i.seen.filter(|s| super::newer_version(s, i.own).is_some()) else {
        return false;
    };
    // сборка разработчика — до чтения конфигурации (D57): без строк о настройке в `hooks.log`
    if super::is_dev_build(i.exe) {
        return false;
    }
    if !auto_enabled(env, i.var) {
        return false;
    }
    if !super::platform_released(i.platform) {
        // строка — не чаще раза в сутки: иначе она шла бы в `hooks.log` на каждом старте сессии
        if state::unreleased_note_due(&env.home, i.now).unwrap_or(true) {
            env.log(&format!(
                "{LOG}: сервер новее ({seen}), но для платформы {} сборки zam не выпускаются — \
                 автообновление не запускается, обновите zam вручную",
                i.platform
            ));
        }
        return false;
    }
    // Замок держится от проверки до отметки попытки и отпускается перед запуском (фон берёт его
    // сам): два старта разом не запустят два обновления — второй либо видит замок занятым, либо
    // берёт его уже после отметки первого (ревью T6). Занят (идёт обновление другой сессии,
    // `zam update` человека) — молча, попытка не тратится; не открылся — строка в `hooks.log`
    // (фон его тоже не возьмёт).
    let lock = match state::try_lock(&env.home) {
        Ok(Some(lock)) => lock,
        Ok(None) => return false,
        Err(e) => {
            env.log(&format!(
                "{LOG}: замок {} не открыть: {e} — фоновое обновление не запущено",
                state::lock_path(&env.home).display()
            ));
            return false;
        }
    };
    let Some(url) = env.server_url() else {
        env.log(&format!(
            "{LOG}: адрес сервера не найден — фоновое обновление не запущено"
        ));
        return false;
    };
    let checks = i.started.elapsed();
    match state::attempt_due(&env.home, seen, i.now) {
        Ok(true) => {}
        Ok(false) => return false,
        Err(e) => {
            env.log(&format!(
                "{LOG}: отметку попытки не записать: {e} — фоновое обновление до {seen} не \
                 запущено"
            ));
            return false;
        }
    }
    drop(lock);
    let marked = i.started.elapsed();
    let args = ["update", "--background"].map(OsStr::new);
    let vars = [(locate::URL_ENV, OsStr::new(&url))];
    if let Err(e) = spawn(i.exe, &args, &env.cwd, &vars) {
        env.log(&format!(
            "{LOG}: фоновое обновление до {seen} не запущено: {e}"
        ));
        return false;
    }
    // время — по частям: проверки (версии, настройка, замок, адрес), отметка попытки
    // `update-attempt.json` (запись файла — её хвост на занятом диске, как у карты кода) и
    // создание процесса
    let total = i.started.elapsed();
    let ms = |d: Duration| d.as_secs_f64() * 1000.0;
    env.log(&format!(
        "{LOG}: фоновое обновление до {seen} запущено за {:.2} мс (проверки {:.2} мс, отметка \
         {:.2} мс, процесс {:.2} мс)",
        ms(total),
        ms(checks),
        ms(marked.saturating_sub(checks)),
        ms(total.saturating_sub(marked))
    ));
    true
}

/// Автообновление включено (§6.3): `ZAM_AUTO_UPDATE` (`var`) не выключает и `[update] auto`
/// домашнего конфига не `false`. Конфиг не читается или не разбирается — включено, причина —
/// строкой в `hooks.log` (решение контроллера задачи 6).
fn auto_enabled(env: &Env, var: Option<&str>) -> bool {
    if var.is_some_and(switched_off) {
        return false;
    }
    match locate::home_update_auto(&env.home) {
        Ok(auto) => auto != Some(false),
        Err(e) => {
            env.log(&format!("{LOG}: {e} — автообновление считается включённым"));
            true
        }
    }
}

/// Значение переменной выключает: `0`, `false`, `no`, `off` — без учёта регистра и пробелов (и
/// у `ZAM_KIMI_INJECT`, M8.10 §4.3).
pub(crate) fn switched_off(v: &str) -> bool {
    ["0", "false", "no", "off"]
        .iter()
        .any(|w| v.trim().eq_ignore_ascii_case(w))
}

/// Итог фонового обновления, ещё не показанный человеку (`update.json` с `reported: false`):
/// строка §6.3 и сам итог (для [`mark_reported`]); см. [`pending_note_at`] — сейчас.
pub fn pending_note(home: &Path) -> Option<(String, UpdateRecord)> {
    pending_note_at(home, crate::cmd::hook::tasks::now_secs())
}

/// [`pending_note`] в момент `now` (секунды Unix). `None` — нет файла, файл не разбирается, итог
/// показан (`reported`), строку уже показали [`SHOWN_MAX`] раз (D54: отметка не ставится —
/// строка не повторяется без конца) или это отказ той же причины, что показан меньше
/// [`SAME_REASON_SECS`] назад (D53: `shown_at` перенесён из прежнего итога; часы назад —
/// показать).
pub fn pending_note_at(home: &Path, now: u64) -> Option<(String, UpdateRecord)> {
    let rec = state::read(home).filter(|r| !r.reported && r.shown < SHOWN_MAX)?;
    let text = match rec.class() {
        None => format!("ZeroAIMemory: zam обновлён до {}", rec.to),
        Some(class) => {
            if rec
                .shown_at
                .is_some_and(|t| state::within(now, t, SAME_REASON_SECS))
            {
                return None;
            }
            format!(
                "ZeroAIMemory: не удалось обновить zam до {} ({}) — zam update",
                rec.to,
                class.text()
            )
        }
    };
    Some((text, rec))
}

/// Отметить показанный итог `shown` (`reported = true`, счётчик показов `shown` + 1, время
/// показа — сейчас) — под замком обновления и только если в `update.json` всё ещё он; см.
/// [`mark_reported_at`].
pub fn mark_reported(home: &Path, shown: &UpdateRecord) -> std::io::Result<bool> {
    mark_reported_at(home, shown, crate::cmd::hook::tasks::now_secs())
}

/// [`mark_reported`] в момент `now`: `Ok(true)` — отмечен; `Ok(false)` — замок занят (идёт
/// обновление, его итог заменит запись) или фон уже записал другой итог (его покажет следующий
/// старт). Замок не открывается — `Err` (строка в `hooks.log`), но показ всё равно считается: поле
/// `shown` и время показа пишутся без замка, если в `update.json` всё ещё тот же итог (D54: после
/// [`SHOWN_MAX`] показов строки нет) **[решение исполнителя M8.10]**: фон без того же замка
/// итог не пишет, гонки с ним нет. Ошибка записи — `Err` (строка повторится на следующем старте).
pub fn mark_reported_at(home: &Path, shown: &UpdateRecord, now: u64) -> std::io::Result<bool> {
    let counted = |cur: UpdateRecord, reported: bool| UpdateRecord {
        reported,
        shown: cur.shown.saturating_add(1),
        shown_at: Some(now),
        ..cur
    };
    let _lock = match state::try_lock(home) {
        Ok(Some(lock)) => lock,
        Ok(None) => return Ok(false),
        Err(e) => {
            if let Some(cur) = state::read(home).filter(|cur| cur == shown) {
                state::write(home, &counted(cur, false))?;
            }
            return Err(e);
        }
    };
    match state::read(home) {
        Some(cur) if cur == *shown => {
            state::write(home, &counted(cur, true))?;
            Ok(true)
        }
        _ => Ok(false),
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::path::PathBuf;

    use super::super::state;
    use super::*;
    use crate::cmd::hook::{Agent, Kind};

    const EXE: &str = if cfg!(windows) { "zam.exe" } else { "zam" };
    const URL: &str = "http://127.0.0.1:9";

    fn tmp(name: &str) -> PathBuf {
        let d = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/tmp/zam-cli-update-auto")
            .join(name);
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Хук `session-start` в проекте `<d>/repo` (адрес сервера — в его CLAUDE.md) с домашним
    /// каталогом `<d>/home`; «установленный» `zam` — `<d>/bin/zam[.exe]` (не каталог сборки).
    fn setup(d: &Path) -> (Env, PathBuf) {
        let repo = d.join("repo");
        let home = d.join("home");
        std::fs::create_dir_all(repo.join(".zeroaimemory")).unwrap();
        std::fs::create_dir_all(home.join(".zeroaimemory")).unwrap();
        std::fs::write(repo.join("CLAUDE.md"), format!("ZeroAIMemoryUrl={URL}\n")).unwrap();
        let env = Env::new(
            Kind::SessionStart,
            Agent::Claude,
            Instant::now(),
            repo,
            home,
        );
        (env, d.join("bin").join(EXE))
    }

    /// Адрес, который хук передаст фону: тот же поиск настроек, что у клиента хука (`ZAM_URL`
    /// процесса тестов сильнее CLAUDE.md проекта).
    fn hook_url(env: &Env) -> String {
        let url = env.server_url().expect("адрес сервера");
        if std::env::var_os("ZAM_URL").is_none() {
            assert_eq!(url, URL);
        }
        url
    }

    fn now() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
    }

    /// Входы хука: сервер `seen`, своя версия `0.0.33`, платформа `linux-x64`, `exe`,
    /// `ZAM_AUTO_UPDATE` = `var`.
    fn inputs<'a>(
        seen: Option<&'a str>,
        exe: &'a Path,
        var: Option<&'a str>,
        at: u64,
    ) -> Inputs<'a> {
        Inputs {
            seen,
            own: "0.0.33",
            platform: "linux-x64",
            exe,
            var,
            now: at,
            started: Instant::now(),
        }
    }

    /// Запуски подменённого запускателя: exe, рабочий каталог, аргументы, окружение.
    type Calls = RefCell<Vec<(PathBuf, PathBuf, Vec<String>, Vec<(String, String)>)>>;

    fn run(env: &Env, i: &Inputs<'_>, calls: &Calls) -> bool {
        maybe_spawn_with(env, i, |exe, args, cwd, vars| {
            let text = |s: &OsStr| s.to_string_lossy().into_owned();
            let args = args.iter().map(|a| text(a)).collect();
            let vars = vars.iter().map(|(k, v)| (k.to_string(), text(v))).collect();
            calls
                .borrow_mut()
                .push((exe.to_path_buf(), cwd.to_path_buf(), args, vars));
            Ok(())
        })
    }

    fn log(env: &Env) -> String {
        std::fs::read_to_string(env.log_path()).unwrap_or_default()
    }

    /// Сервер новее — `<exe> update --background` в каталоге хука, адрес хука — в окружении
    /// `ZAM_URL` (не в аргументах), без токена; время по частям — строкой в `hooks.log`. Офлайн,
    /// тот же или старее — без запуска.
    #[test]
    fn auto_update_spawns_when_server_newer() {
        let (env, exe) = setup(&tmp("newer"));
        let url = hook_url(&env);
        let calls = Calls::default();
        for seen in [
            None,
            Some("0.0.33"),
            Some("v0.0.33"),
            Some("0.0.32"),
            Some("мусор"),
        ] {
            assert!(
                !run(&env, &inputs(seen, &exe, None, now()), &calls),
                "{seen:?}"
            );
        }
        assert!(calls.borrow().is_empty());
        assert!(run(
            &env,
            &inputs(Some("0.0.34-m9"), &exe, None, now()),
            &calls
        ));
        let calls = calls.into_inner();
        assert_eq!(calls.len(), 1);
        let (e, cwd, args, vars) = &calls[0];
        assert_eq!(e, &exe);
        assert_eq!(cwd, &env.cwd);
        assert_eq!(args, &["update", "--background"]);
        assert_eq!(vars, &[("ZAM_URL".to_string(), url.clone())]);
        let log = log(&env);
        let line = log
            .lines()
            .find(|l| l.contains("обновление zam: фоновое обновление до 0.0.34-m9 запущено за "))
            .unwrap_or_else(|| panic!("{log}"));
        assert!(
            line.contains("(проверки ")
                && line.contains(", отметка ")
                && line.contains(", процесс "),
            "{line}"
        );
        // отметка попытки — на версию сервера
        let mark =
            std::fs::read_to_string(state::dir(&env.home).join("update-attempt.json")).unwrap();
        assert!(mark.contains("0.0.34-m9"), "{mark}");
    }

    /// Два старта подряд — один запуск (отметка попытки); через час — снова. Занятый замок (идёт
    /// обновление) — без запуска, и попытка на эту версию не тратится.
    #[test]
    fn auto_update_spawns_once_under_lock() {
        let (env, exe) = setup(&tmp("once"));
        let calls = Calls::default();
        let t = now();
        assert!(run(&env, &inputs(Some("0.0.34"), &exe, None, t), &calls));
        assert!(!run(
            &env,
            &inputs(Some("0.0.34"), &exe, None, t + 1),
            &calls
        ));
        assert!(!run(
            &env,
            &inputs(Some("v0.0.34"), &exe, None, t + 3599),
            &calls
        ));
        assert_eq!(calls.borrow().len(), 1);
        assert!(run(
            &env,
            &inputs(Some("0.0.34"), &exe, None, t + 3600),
            &calls
        ));
        assert_eq!(calls.borrow().len(), 2);
        let held = state::try_lock(&env.home).unwrap().expect("замок свободен");
        assert!(!run(
            &env,
            &inputs(Some("0.0.35"), &exe, None, t + 3601),
            &calls
        ));
        assert_eq!(calls.borrow().len(), 2);
        drop(held);
        assert!(run(
            &env,
            &inputs(Some("0.0.35"), &exe, None, t + 3602),
            &calls
        ));
        assert_eq!(calls.borrow().len(), 3);
    }

    /// `ZAM_AUTO_UPDATE` = `0 | false | no | off` (регистр и пробелы — любые) или `[update] auto =
    /// false` — выключено, попытка не тратится; иное значение переменной и `auto = true` —
    /// включено; конфиг не разбирается — включено и строка в `hooks.log`.
    #[test]
    fn auto_update_off_by_env_and_config() {
        let (env, exe) = setup(&tmp("off"));
        let cfg = env.home.join(".zeroaimemory/config.toml");
        let calls = Calls::default();
        for v in ["0", "false", "NO", " Off "] {
            assert!(
                !run(&env, &inputs(Some("0.0.40"), &exe, Some(v), now()), &calls),
                "{v}"
            );
        }
        std::fs::write(&cfg, "[update]\nauto = false\n").unwrap();
        assert!(!run(
            &env,
            &inputs(Some("0.0.40"), &exe, None, now()),
            &calls
        ));
        // переменная «включено» конфиг не перекрывает: выключает любой из двух
        assert!(!run(
            &env,
            &inputs(Some("0.0.40"), &exe, Some("1"), now()),
            &calls
        ));
        assert!(calls.borrow().is_empty());
        std::fs::write(&cfg, "[update]\nauto = true\n").unwrap();
        assert!(run(
            &env,
            &inputs(Some("0.0.40"), &exe, Some("1"), now()),
            &calls
        ));
        std::fs::remove_file(&cfg).unwrap();
        assert!(run(
            &env,
            &inputs(Some("0.0.41"), &exe, Some(""), now()),
            &calls
        ));
        std::fs::write(&cfg, "[update]\nauto = \"нет\"\n").unwrap();
        assert!(run(
            &env,
            &inputs(Some("0.0.42"), &exe, None, now()),
            &calls
        ));
        assert_eq!(calls.borrow().len(), 3);
        let log = log(&env);
        assert!(
            log.contains("обновление zam: ") && log.contains("автообновление считается включённым"),
            "{log}"
        );
    }

    /// C1: платформа без выпусков — без запуска и без отметки попытки, причина — в `hooks.log`
    /// (строки человеку нет); строка — не чаще раза в сутки, при выключенном автообновлении —
    /// нет вовсе.
    #[test]
    fn auto_update_skips_unreleased_platform() {
        let (env, exe) = setup(&tmp("platform"));
        let calls = Calls::default();
        let t = now();
        let at = |now: u64| Inputs {
            platform: "unknown",
            ..inputs(Some("0.0.34"), &exe, None, now)
        };
        assert!(!run(&env, &at(t), &calls));
        assert!(calls.borrow().is_empty());
        assert!(!state::dir(&env.home).join("update-attempt.json").exists());
        let line = "обновление zam: сервер новее (0.0.34), но для платформы unknown сборки zam не \
                    выпускаются";
        let count = || log(&env).matches(line).count();
        assert_eq!(count(), 1, "{}", log(&env));
        // следующий старт в те же сутки — без строки; через сутки — снова
        assert!(!run(&env, &at(t + 60), &calls));
        assert_eq!(count(), 1);
        assert!(!run(&env, &at(t + state::UNRELEASED_NOTE_SECS), &calls));
        assert_eq!(count(), 2);
        // автообновление выключено — ни строки, ни отметки
        let (env, exe) = setup(&tmp("platform-off"));
        let i = Inputs {
            platform: "unknown",
            ..inputs(Some("0.0.34"), &exe, Some("0"), t)
        };
        assert!(!run(&env, &i, &calls));
        assert!(!log(&env).contains("сборки zam не"), "{}", log(&env));
        assert!(
            !state::dir(&env.home)
                .join("update-unreleased.json")
                .exists()
        );
    }

    /// Сборка разработчика (`target/{debug,release}/`, их `deps/` — и сам процесс тестов) — без
    /// запуска; попытка не тратится.
    #[test]
    fn auto_update_skips_dev_build() {
        let d = tmp("dev");
        let (env, exe) = setup(&d);
        let calls = Calls::default();
        let own = std::env::current_exe().unwrap();
        let mut dev = vec![
            d.join("target").join("debug").join(EXE),
            d.join("target")
                .join("release")
                .join("deps")
                .join("zam-0123.exe"),
        ];
        if crate::cmd::update::is_dev_build(&own) {
            dev.push(own);
        }
        for dev in dev {
            assert!(
                !run(&env, &inputs(Some("0.0.34"), &dev, None, now()), &calls),
                "{dev:?}"
            );
        }
        assert!(calls.borrow().is_empty());
        assert!(run(
            &env,
            &inputs(Some("0.0.34"), &exe, None, now()),
            &calls
        ));
    }

    /// Гонка стартов (ревью T6): к запуску отметка попытки уже записана, а замок отпущен (фон
    /// возьмёт его сам); 16 стартов разом на одну версию — ровно один запуск: остальные видят
    /// замок занятым или отметку первого.
    #[test]
    fn auto_update_marks_under_lock_one_of_concurrent() {
        let (env, exe) = setup(&tmp("race"));
        let mark = state::dir(&env.home).join("update-attempt.json");
        let t = now();
        let ok = maybe_spawn_with(
            &env,
            &inputs(Some("0.0.34"), &exe, None, t),
            |_, _, _, _| {
                let m = std::fs::read_to_string(&mark).expect("отметка до запуска");
                assert!(m.contains("0.0.34"), "{m}");
                assert!(
                    state::try_lock(&env.home).unwrap().is_some(),
                    "замок отпущен до запуска"
                );
                Ok(())
            },
        );
        assert!(ok);

        let spawned = std::sync::Mutex::new(0usize);
        let n = 16;
        let gate = std::sync::Barrier::new(n);
        std::thread::scope(|s| {
            for _ in 0..n {
                s.spawn(|| {
                    gate.wait();
                    let i = inputs(Some("0.0.35"), &exe, None, t);
                    maybe_spawn_with(&env, &i, |_, _, _, _| {
                        *spawned.lock().unwrap() += 1;
                        Ok(())
                    })
                });
            }
        });
        assert_eq!(*spawned.lock().unwrap(), 1, "{}", log(&env));
        let log = log(&env);
        assert_eq!(
            log.matches("фоновое обновление до 0.0.35 запущено за ")
                .count(),
            1,
            "{log}"
        );
        assert!(!log.contains("не запущено"), "{log}");
    }

    /// Сбои замка и отметки попытки — строкой в `hooks.log` (ревью T6), без запуска: на месте
    /// `update.lock` или `update-attempt.json` — каталог.
    #[test]
    fn auto_update_lock_and_mark_errors_logged() {
        let calls = Calls::default();
        let (env, exe) = setup(&tmp("lock-err"));
        std::fs::create_dir_all(state::lock_path(&env.home)).unwrap();
        assert!(!run(
            &env,
            &inputs(Some("0.0.34"), &exe, None, now()),
            &calls
        ));
        let l = log(&env);
        assert!(
            l.contains("обновление zam: замок ")
                && l.contains("не открыть: ")
                && l.contains("фоновое обновление не запущено"),
            "{l}"
        );

        let (env, exe) = setup(&tmp("mark-err"));
        std::fs::create_dir_all(state::dir(&env.home).join("update-attempt.json")).unwrap();
        assert!(!run(
            &env,
            &inputs(Some("0.0.34"), &exe, None, now()),
            &calls
        ));
        let l = log(&env);
        assert!(
            l.contains("обновление zam: отметку попытки не записать: ")
                && l.contains("фоновое обновление до 0.0.34 не запущено"),
            "{l}"
        );
        assert!(calls.borrow().is_empty());
        // замок после сбоя отметки отпущен
        assert!(state::try_lock(&env.home).unwrap().is_some());
    }

    /// Сбой запускателя — строка в `hooks.log`, `false`.
    #[test]
    fn auto_update_spawn_error_logged() {
        let (env, exe) = setup(&tmp("spawn-err"));
        let ok = maybe_spawn_with(
            &env,
            &inputs(Some("0.0.34"), &exe, None, now()),
            |_, _, _, _| Err(std::io::Error::other("нет exe")),
        );
        assert!(!ok);
        let log = log(&env);
        assert!(
            log.contains("обновление zam: фоновое обновление до 0.0.34 не запущено: нет exe"),
            "{log}"
        );
    }

    /// Итог без поля `class` (запись прежней версии: класс — по тексту причины).
    fn record(ok: bool, to: &str, error: Option<&str>, reported: bool) -> UpdateRecord {
        UpdateRecord {
            from: "0.0.33".into(),
            to: to.into(),
            at: "2026-12-04T12:31:00Z".into(),
            ok,
            error: error.map(String::from),
            reported,
            class: None,
            shown: 0,
            shown_at: None,
        }
    }

    /// Фоновый отказ класса `class` в момент `now` поверх прежнего итога в `home` — как его
    /// пишет `zam update --background` ([`UpdateRecord::finished`]).
    fn bg_fail(home: &Path, class: super::super::ErrorClass, now: u64) -> UpdateRecord {
        let f = super::super::Failure {
            class,
            text: "текст причины".into(),
        };
        let rec = UpdateRecord::finished(
            "0.0.33".into(),
            "0.0.35".into(),
            now,
            Some(&f),
            true,
            state::read(home).as_ref(),
        );
        state::write(home, &rec).unwrap();
        rec
    }

    /// Строка итога — один раз: успех, отказ с классом причины; показанный и чужой (изменился
    /// после показа, занят замок) итог не отмечается.
    #[test]
    fn pending_note_once_and_classes() {
        let home = tmp("note");
        assert!(pending_note(&home).is_none());
        state::write(&home, &record(true, "0.0.34", None, true)).unwrap();
        assert!(pending_note(&home).is_none(), "показан человеку сам");
        let ok = record(true, "0.0.34-m9", None, false);
        state::write(&home, &ok).unwrap();
        let (text, rec) = pending_note(&home).unwrap();
        assert_eq!(text, "ZeroAIMemory: zam обновлён до 0.0.34-m9");
        assert_eq!(rec, ok);
        assert!(mark_reported(&home, &rec).unwrap());
        assert!(pending_note(&home).is_none());
        assert!(state::read(&home).unwrap().reported);
        for (error, class) in [
            ("нет связи с сервером: таймаут", "сеть"),
            (
                "контрольная сумма загруженного zam не совпала с сообщённой сервером",
                "контрольная сумма",
            ),
            (
                "не удалось заменить zam.exe: отказано в доступе",
                "замена файла",
            ),
            ("сервер ответил HTTP 502 на загрузку zam", "сервер"),
            ("на сервере нет zam для linux-x64", "сервер"),
            ("что-то иное", "прочее"),
        ] {
            state::write(&home, &record(false, "0.0.35", Some(error), false)).unwrap();
            let (text, _) = pending_note(&home).unwrap();
            assert_eq!(
                text,
                format!("ZeroAIMemory: не удалось обновить zam до 0.0.35 ({class}) — zam update")
            );
        }
        // итог сменился после показа (фон записал новый) — старый показ его не отмечает
        let (_, shown) = pending_note(&home).unwrap();
        let newer = record(true, "0.0.36", None, false);
        state::write(&home, &newer).unwrap();
        assert!(!mark_reported(&home, &shown).unwrap());
        assert_eq!(state::read(&home).unwrap(), newer);
        // идёт обновление (замок занят) — не отмечать: его итог заменит запись
        let held = state::try_lock(&home).unwrap().unwrap();
        assert!(!mark_reported(&home, &newer).unwrap());
        drop(held);
        assert!(mark_reported(&home, &newer).unwrap());
        let marked = state::read(&home).unwrap();
        assert_eq!((marked.reported, marked.shown), (true, 1));
        assert!(marked.shown_at.is_some());
    }

    /// M8.10 §11, D59: класс «версия» — у отказа пробы и сравнения версий (по тексту записи
    /// прежней версии) и у записи с полем `class: "version"` (текст тогда не важен).
    #[test]
    fn version_class() {
        let home = tmp("version-class");
        let line = "ZeroAIMemory: не удалось обновить zam до 0.0.35 (версия) — zam update";
        for error in [
            "новый zam не ответил на --version за 120 с",
            "новый zam завершился с ошибкой (код 1)",
            "версия нового zam (0.0.33) не новее этой (0.0.33)",
        ] {
            state::write(&home, &record(false, "0.0.35", Some(error), false)).unwrap();
            assert_eq!(pending_note(&home).unwrap().0, line, "{error}");
        }
        let rec = UpdateRecord {
            class: Some("version".into()),
            ..record(false, "0.0.35", Some("что-то иное"), false)
        };
        state::write(&home, &rec).unwrap();
        assert_eq!(pending_note(&home).unwrap().0, line);
        // неизвестный код (запись новой версии) — класс по тексту
        let rec = UpdateRecord {
            class: Some("disk".into()),
            ..record(
                false,
                "0.0.35",
                Some("новый zam не запускается: нет"),
                false,
            )
        };
        state::write(&home, &rec).unwrap();
        assert_eq!(pending_note(&home).unwrap().0, line);
    }

    /// M8.10 §11, D53: отказ той же причины, что уже показан, — строка не чаще раза в сутки
    /// (время показа переносится в новый итог фоном); другая причина — строка сразу; через сутки
    /// — снова; часы назад — показать.
    #[test]
    fn same_reason_once_a_day() {
        use super::super::ErrorClass;
        let home = tmp("same-reason");
        let t0 = 1_800_000_000;
        let first = bg_fail(&home, ErrorClass::Server, t0);
        let (text, rec) = pending_note_at(&home, t0 + 1).expect("первый отказ — строка");
        assert!(text.contains("(сервер)"), "{text}");
        assert_eq!(rec, first);
        assert!(mark_reported_at(&home, &rec, t0 + 1).unwrap());
        // фон через час — та же причина: строки нет до суток с показа
        bg_fail(&home, ErrorClass::Server, t0 + 3600);
        let again = state::read(&home).unwrap();
        assert_eq!((again.reported, again.shown_at), (false, Some(t0 + 1)));
        assert!(pending_note_at(&home, t0 + 3601).is_none());
        assert!(pending_note_at(&home, t0 + SAME_REASON_SECS).is_none());
        // сутки с показа прошли — строка
        let (text, rec) = pending_note_at(&home, t0 + 1 + SAME_REASON_SECS).expect("через сутки");
        assert!(text.contains("(сервер)"), "{text}");
        // часы назад — показать
        assert!(pending_note_at(&home, t0).is_some());
        assert!(mark_reported_at(&home, &rec, t0 + 1 + SAME_REASON_SECS).unwrap());
        // другая причина — сразу
        bg_fail(&home, ErrorClass::Net, t0 + 2 + SAME_REASON_SECS);
        let (text, _) = pending_note_at(&home, t0 + 3 + SAME_REASON_SECS).expect("другая причина");
        assert!(text.contains("(сеть)"), "{text}");
    }

    /// M8.10 §11, D54: замок не открывается (на его месте — каталог) — отметка «показан» не
    /// ставится, но показ считается: после трёх показов строки нет; итог сменился — счёт заново.
    #[test]
    fn shown_counter_max_3() {
        let home = tmp("shown-max");
        std::fs::create_dir_all(state::lock_path(&home)).unwrap();
        let t0 = 1_800_000_000;
        state::write(&home, &record(true, "0.0.35", None, false)).unwrap();
        for n in 1..=SHOWN_MAX {
            let (text, rec) = pending_note_at(&home, t0).unwrap_or_else(|| panic!("показ {n}"));
            assert_eq!(text, "ZeroAIMemory: zam обновлён до 0.0.35");
            assert!(
                mark_reported_at(&home, &rec, t0).is_err(),
                "замок не открыть"
            );
            let cur = state::read(&home).unwrap();
            assert_eq!(
                (cur.reported, cur.shown, cur.shown_at),
                (false, n, Some(t0))
            );
        }
        assert!(pending_note_at(&home, t0).is_none(), "после трёх показов");
        assert!(pending_note_at(&home, t0 + 10 * SAME_REASON_SECS).is_none());
        // новый итог — новый счёт
        state::write(&home, &record(true, "0.0.36", None, false)).unwrap();
        assert!(pending_note_at(&home, t0).is_some());
        // показанный итог сменился до отметки — счётчик нового не трогается
        let (_, stale) = pending_note_at(&home, t0).unwrap();
        state::write(&home, &record(true, "0.0.37", None, false)).unwrap();
        assert!(mark_reported_at(&home, &stale, t0).is_err());
        assert_eq!(state::read(&home).unwrap().shown, 0);
    }

    /// M8.10 §11, D57: сборка разработчика проверяется до конфигурации — конфиг не разбирается,
    /// а строки «считается включённым» в `hooks.log` нет; установленная копия при том же конфиге
    /// её пишет (контроль).
    #[test]
    fn dev_build_checked_before_config() {
        let d = tmp("dev-config");
        let (env, exe) = setup(&d);
        std::fs::write(
            env.home.join(".zeroaimemory/config.toml"),
            "[update]\nauto = \"нет\"\n",
        )
        .unwrap();
        let calls = Calls::default();
        let dev = d.join("target").join("debug").join(EXE);
        assert!(!run(
            &env,
            &inputs(Some("0.0.34"), &dev, None, now()),
            &calls
        ));
        assert!(calls.borrow().is_empty());
        assert!(!log(&env).contains("считается включённым"), "{}", log(&env));
        assert!(run(
            &env,
            &inputs(Some("0.0.34"), &exe, None, now()),
            &calls
        ));
        assert!(
            log(&env).contains("автообновление считается включённым"),
            "{}",
            log(&env)
        );
    }
}
