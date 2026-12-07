//! Подготовка комплекта помощником обновления (M8.9 §5.3 шаги 2–3; раскладка — M8.10 §11, M4):
//! выпуск на GitHub, место, загрузка, сверка SHA-256, распаковка и проба версии — до остановки
//! службы; затем место для замены файлов ([`space_plan`]).

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use zam_core::version::{self, PLATFORM, Version};

use super::env::{exe_name, trusted_url};
use super::flow::{Helper, Step, Stop};
use super::probe::{probe_version_until, probe_window};
use super::signals::SIGNAL;
use super::{FETCH_SETTLE, POLL, PREPARE_LIMIT, PROBE_SPARE, SPACE_RESERVE, SUMS_MAX, span_text};
#[cfg(unix)]
use crate::update::fsowner;
use crate::update::install::{self, Existing};
use crate::update::job::JobState;
use crate::update::releases;

/// Готовый к замене комплект.
pub(super) struct Prepared {
    pub(super) stage: PathBuf,
    pub(super) files: Vec<PathBuf>,
    pub(super) download: PathBuf,
}

/// Сумма размеров файлов `files` (пути относительно `root`); нет файла — 0.
pub fn files_size(root: &Path, files: &[PathBuf]) -> u64 {
    files
        .iter()
        .filter_map(|rel| std::fs::symlink_metadata(root.join(rel)).ok())
        .filter(|m| m.is_file())
        .map(|m| m.len())
        .fold(0, u64::saturating_add)
}

/// Место для замены файлов (после распаковки, до остановки службы): `(каталог, нужно байт)`. Том
/// установки — новые файлы (`stage`, `stage_bytes`: каждый ложится рядом с целью временным файлом)
/// и заменяемые прежние (`replaced_bytes`: Linux — их копия в `<установка>/.update`, Windows —
/// занятый файл уходит в `*.old-<n>`); том рабочего каталога — копия прежних. К каждому —
/// [`SPACE_RESERVE`]. Каталоги на одном томе — решает больший итог (у тома установки он не меньше).
pub fn space_plan(
    install: &Path,
    work: &Path,
    stage_bytes: u64,
    replaced_bytes: u64,
) -> [(PathBuf, u64); 2] {
    [
        (
            install.to_path_buf(),
            stage_bytes
                .saturating_add(replaced_bytes)
                .saturating_add(SPACE_RESERVE),
        ),
        (
            work.to_path_buf(),
            replaced_bytes.saturating_add(SPACE_RESERVE),
        ),
    ]
}

/// Не хватает места на томе каталога `dir`: свободно `free`, нужно `need` байт — причина `failed`.
pub fn short_of_space(dir: &Path, free: u64, need: u64) -> Option<String> {
    let mb = |b: u64| b.div_ceil(1 << 20);
    (free < need).then(|| {
        format!(
            "мало места на томе {}: свободно {} МБ, для замены файлов нужно не меньше {} МБ (новые \
             файлы, копия заменяемых и запас {} МБ) — служба не останавливалась",
            dir.display(),
            free >> 20,
            mb(need),
            SPACE_RESERVE >> 20
        )
    })
}

/// Уборка каталога загрузки после неудачи. Windows — с повтором (M8.10 §11, D29): антивирус или
/// индексатор ненадолго держит только что закрытый архив, а поток загрузки, не уложившийся в
/// ожидание, мог ещё не закрыть файл; Linux — один раз (открытый файл удаляется).
fn remove_download(dir: &Path) {
    let tries = if cfg!(windows) { 10 } else { 1 };
    for i in 0..tries {
        match std::fs::remove_dir_all(dir) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound && i + 1 < tries => {
                std::thread::sleep(Duration::from_millis(500));
            }
            _ => return,
        }
    }
}

/// Каталоги прежних загрузок рабочего каталога (имя — версия) — удаляются.
fn sweep_downloads(work: &Path) {
    let Ok(rd) = std::fs::read_dir(work) else {
        return;
    };
    for e in rd.flatten() {
        let n = e.file_name().to_string_lossy().into_owned();
        if version::parse(&n).is_some_and(|v| v.to_string() == n)
            && e.file_type().is_ok_and(|t| t.is_dir())
        {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

impl Helper<'_> {
    /// До остановки службы, после распаковки: от root — каталоги комплекта внутри каталога
    /// установки (`fsowner::check_install_dirs`: настоящий каталог root без записи группе и
    /// прочим); место на томах установки и рабочего каталога ([`space_plan`]). Свободное место
    /// не узнать — строка журнала, замена идёт.
    pub(super) fn ready_to_replace(&self, p: &Prepared) -> Result<(), String> {
        #[cfg(unix)]
        if fsowner::is_root() {
            fsowner::check_install_dirs(&self.env.install_dir, &p.files)?;
        }
        let stage = files_size(&p.stage, &p.files);
        let replaced = files_size(&self.env.install_dir, &p.files);
        for (dir, need) in space_plan(&self.env.install_dir, &self.env.work, stage, replaced) {
            match fs4::available_space(&dir) {
                Ok(free) => {
                    if let Some(why) = short_of_space(&dir, free, need) {
                        return Err(why);
                    }
                }
                Err(e) => self
                    .log
                    .line(&format!("свободное место {}: {e}", dir.display())),
            }
        }
        Ok(())
    }

    /// Шаги 2–3: адреса, выпуск, место, загрузка, проверка, распаковка, проба версии.
    pub(super) fn prepare(&self, target: &Version) -> Step<Prepared> {
        let cfg = &self.env.cfg.update;
        if !trusted_url(&cfg.api_url) {
            return Err(Stop::Fail(format!(
                "[update] api_url {} — не https://: помощник \
                 обновления ему не доверяет",
                cfg.api_url
            )));
        }
        let deadline = self.t0 + PREPARE_LIMIT.min(self.remaining());
        self.step(
            JobState::Downloading,
            format!("выпуск v{target} на GitHub ({})", cfg.repo),
        )?;
        // в своём потоке с опросом сигнала, как загрузка: круг повторов — до 5 мин, сигнал
        // прерывает шаг сразу (служба ещё не тронута — отказ без отката)
        let (api, repo, v) = (cfg.api_url.clone(), cfg.repo.clone(), target.clone());
        let rel = self
            .polled(
                &format!("запрос выпуска v{target} на GitHub"),
                deadline,
                move || releases::by_tag(&api, &repo, &v),
            )?
            .map_err(|e| release_error(target, e))?;
        let flavor = crate::update::flavor(&self.env.install_dir);
        let name = releases::asset_name(target, PLATFORM, flavor);
        let archive = rel
            .asset(&name)
            .ok_or_else(|| format!("в выпуске v{target} нет комплекта {name}"))?
            .clone();
        let sums = rel
            .asset(releases::SUMS_NAME)
            .ok_or_else(|| format!("в выпуске v{target} нет {}", releases::SUMS_NAME))?
            .clone();
        for a in [&archive, &sums] {
            if !trusted_url(&a.url) {
                return Err(Stop::Fail(format!(
                    "ссылка файла {} — не https://: {}",
                    a.name, a.url
                )));
            }
        }
        if sums.size > SUMS_MAX {
            return Err(Stop::Fail(format!(
                "{} больше {} КиБ",
                releases::SUMS_NAME,
                SUMS_MAX >> 10
            )));
        }
        let need = archive.size.saturating_mul(3);
        for d in [&self.env.install_dir, &self.env.work] {
            match fs4::available_space(d) {
                Ok(free) if free < need => {
                    return Err(Stop::Fail(format!(
                        "мало места на томе {}: свободно {} МБ, нужно не меньше {} МБ (три \
                         размера комплекта)",
                        d.display(),
                        free >> 20,
                        need >> 20
                    )));
                }
                Ok(_) => {}
                Err(e) => self
                    .log
                    .line(&format!("свободное место {}: {e}", d.display())),
            }
        }
        // прежние загрузки (прерванные задачи) — не нужны
        sweep_downloads(&self.env.work);
        let download = self.env.work.join(target.to_string());
        install::empty_dir(&download, Existing::Recreate)
            .map_err(|e| format!("каталог загрузки: {e}"))?;
        let res = self.fetch_and_verify(target, &archive, &sums, &download, deadline);
        if res.is_err() {
            remove_download(&download);
        }
        res
    }

    /// Загрузка `SHA256SUMS` (`sums`) и архива `archive`, сверка, распаковка, проба версии.
    fn fetch_and_verify(
        &self,
        target: &Version,
        archive: &releases::Asset,
        sums: &releases::Asset,
        download: &Path,
        deadline: Instant,
    ) -> Step<Prepared> {
        self.step(
            JobState::Downloading,
            format!("загрузка {} ({} МБ)", archive.name, archive.size >> 20),
        )?;
        let sums_path = download.join(releases::SUMS_NAME);
        self.fetch(&sums.url, &sums_path, sums.size, deadline)?;
        let archive_path = download.join(&archive.name);
        self.fetch(&archive.url, &archive_path, archive.size, deadline)?;
        self.step(
            JobState::Verifying,
            format!("проверка SHA-256 и распаковка {}", archive.name),
        )?;
        let text = std::fs::read_to_string(&sums_path)
            .map_err(|e| format!("{}: {e}", releases::SUMS_NAME))?;
        let want = releases::parse_sha256sums(&text)
            .remove(&archive.name)
            .ok_or_else(|| format!("в {} нет суммы {}", releases::SUMS_NAME, archive.name))?;
        let actual = {
            let _b = self.beat();
            zam_fetch::sha256_file(&archive_path).map_err(|e| e.to_string())?
        };
        if actual != want {
            return Err(Stop::Fail(format!(
                "SHA-256 {} не совпал с {}: ожидалось {want}, получено {actual}",
                archive.name,
                releases::SUMS_NAME
            )));
        }
        if Instant::now() >= deadline {
            return Err(Stop::Fail("подготовка не уложилась в срок".into()));
        }
        let top = archive
            .name
            .strip_suffix(".zip")
            .or_else(|| archive.name.strip_suffix(".tar.gz"))
            .unwrap_or(&archive.name)
            .to_string();
        let stage = download.join("stage");
        let files = {
            let _b = self.beat();
            install::stage(&archive_path, &top, &stage).map_err(|e| e.to_string())?
        };
        let _ = std::fs::remove_file(&archive_path);
        // проба — до [`PROBE_TIMEOUT`] (2 мин) от этого момента, даже если распаковка кончилась у
        // края срока подготовки: исправный комплект не теряется из-за срока (M8.9, волна правок
        // стыков, W6.1); поток пробы ждётся с запасом [`PROBE_SPARE`] на `kill` и `wait`. В своём
        // потоке с ходом и опросом сигнала, как загрузка (служба ещё не тронута — сигнал
        // прерывает шаг без отката); процесс пробы при сигнале и по сроку убивается (W6.2)
        let exe = stage.join(exe_name());
        let (probe_until, wait_until) = probe_window(deadline, Instant::now());
        let stop = self.stop_flag();
        let staged = self
            .polled_settle(
                "проба версии распакованного сервера",
                wait_until,
                Some(PROBE_SPARE),
                move || probe_version_until(&exe, probe_until, &stop),
            )?
            .map_err(|e| format!("распакованный сервер: {e}"))?;
        if staged != *target {
            return Err(Stop::Fail(format!(
                "распакованный сервер называет версию {staged}, а не {target}"
            )));
        }
        self.log.line(&format!(
            "комплект проверен: {} файлов, версия {staged}",
            files.len()
        ));
        Ok(Prepared {
            stage,
            files,
            download: download.to_path_buf(),
        })
    }

    /// Загрузка `url` в `dest` с размером `size` в отдельном потоке: срок `deadline`, ход
    /// [`Beat`](super::jobfile::Beat); сигнал проверяется раз в [`POLL`]. Сбой сети, 5xx,
    /// оборванное тело — до трёх повторов с начала через 2, 5 и 10 с
    /// (`zam_fetch::download_with_retry`, M8.9 T11). Сигнал или срок — флаг остановки загрузки
    /// (M8.10 §11, D29): поток бросает её между блоками тела и в паузах, помощник ждёт его до
    /// [`FETCH_SETTLE`] — уборка каталога загрузки идёт после закрытия файла.
    fn fetch(&self, url: &str, dest: &Path, size: u64, deadline: Instant) -> Step<()> {
        let (u, d) = (url.to_string(), dest.to_path_buf());
        let signal = self.stop_flag();
        let stop = move || signal() || Instant::now() >= deadline;
        self.polled_settle(
            &format!("загрузка {url}"),
            deadline,
            Some(FETCH_SETTLE),
            move || {
                zam_fetch::download_with_retry(
                    &u,
                    &d,
                    Some(size),
                    &zam_fetch::DOWNLOAD_RETRY_PAUSES,
                    &stop,
                )
            },
        )?
        .map_err(|e| Stop::Fail(e.to_string()))
    }

    /// Блокирующий шаг `f` подготовки (запрос выпуска, загрузка) в своём потоке, с фоновым ходом
    /// ([`Beat`](super::jobfile::Beat)) и опросом флага сигнала раз в [`POLL`]: сигнал —
    /// [`Stop::Signal`] сразу (поток дорабатывает впустую, служба ещё не тронута), срок
    /// `deadline` вышел или поток кончился без итога — отказ «`what`: не уложилось в <срок от
    /// начала помощника>» (M8.9, волна правок стыков, W6.1: фактический срок, а не всегда
    /// «50 мин»).
    fn polled<T: Send + 'static>(
        &self,
        what: &str,
        deadline: Instant,
        f: impl FnOnce() -> T + Send + 'static,
    ) -> Step<T> {
        self.polled_settle(what, deadline, None, f)
    }

    /// [`Helper::polled`]; `settle` — сколько ждать поток после сигнала и после срока (проба
    /// убивает свой процесс сама и выходит за доли секунды — помощник не выходит раньше неё,
    /// W6.2; загрузка бросает файл по своему флагу — уборка после неё, M8.10 §11, D29).
    fn polled_settle<T: Send + 'static>(
        &self,
        what: &str,
        deadline: Instant,
        settle: Option<Duration>,
        f: impl FnOnce() -> T + Send + 'static,
    ) -> Step<T> {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(f());
        });
        let _b = self.beat();
        loop {
            if let Some(n) = self.interrupted() {
                if let Some(s) = settle {
                    let _ = rx.recv_timeout(s);
                }
                return Err(Stop::Signal(n));
            }
            let left = deadline.saturating_duration_since(Instant::now());
            match rx.recv_timeout(left.min(POLL)) {
                Ok(r) => return Ok(r),
                Err(RecvTimeoutError::Timeout) if Instant::now() < deadline => {}
                Err(e) => {
                    if let (RecvTimeoutError::Timeout, Some(s)) = (e, settle) {
                        let _ = rx.recv_timeout(s);
                    }
                    let limit = deadline.saturating_duration_since(self.t0);
                    return Err(Stop::Fail(format!(
                        "{what}: не уложилось в {}",
                        span_text(limit)
                    )));
                }
            }
        }
    }

    /// Флаг прерывания для потока шага ([`Helper::interrupted`] без учёта отката — шаги
    /// подготовки идут до остановки службы): флаг теста или [`SIGNAL`].
    fn stop_flag(&self) -> impl Fn() -> bool + Send + 'static {
        let flag = self.args.interrupt.clone();
        move || match &flag {
            Some(f) => f.load(Ordering::SeqCst) != 0,
            None => SIGNAL.load(Ordering::SeqCst) != 0,
        }
    }
}

/// Причина `failed` по ошибке запроса выпуска `v<target>`: [`releases::ReleasesError::NoRelease`]
/// сам называет выпуск — без приставки (иначе «выпуск vX: выпуска vX …», раунд 1 рецензии T3,
/// Minor 2); прочие — с приставкой «выпуск vX: ».
fn release_error(target: &Version, e: releases::ReleasesError) -> String {
    match e {
        releases::ReleasesError::NoRelease { .. } => e.to_string(),
        e => format!("выпуск v{target}: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Раунд 1 рецензии T3, Minor 2: `NoRelease` сам называет выпуск — без приставки «выпуск
    /// vX:» (иначе выпуск назван дважды); прочие ошибки — с приставкой.
    #[test]
    fn release_error_names_version_once() {
        let v = zam_core::version::parse("0.0.99").unwrap();
        let none = releases::ReleasesError::NoRelease {
            tag: "v0.0.99".into(),
        };
        assert_eq!(
            release_error(&v, none),
            "выпуска v0.0.99 на GitHub нет (код 404) — проверьте версию и [update] repo"
        );
        let bad = releases::ReleasesError::Invalid("не JSON".into());
        assert_eq!(
            release_error(&v, bad),
            "выпуск v0.0.99: ответ GitHub не разобран: не JSON"
        );
    }

    /// S9: место для замены — новые файлы, копия заменяемых и запас на томе установки; копия и
    /// запас на томе рабочего каталога; не хватает — причина с цифрами, до остановки службы.
    #[test]
    fn space_plan_counts_new_and_replaced() {
        let d = crate::test_util::dir_in_target("update-apply-space");
        let (inst, stage) = (d.join("install"), d.join("stage"));
        for (root, n) in [(&inst, 1000usize), (&stage, 3000)] {
            std::fs::create_dir_all(root.join("lib")).unwrap();
            std::fs::write(root.join("zam-server"), vec![0u8; n]).unwrap();
        }
        std::fs::write(stage.join("lib").join("new.so"), vec![0u8; 500]).unwrap();
        let files = vec![
            PathBuf::from("zam-server"),
            ["lib", "new.so"].iter().collect::<PathBuf>(),
        ];
        // заменяется только существующий; нового в установке ещё нет
        assert_eq!(files_size(&inst, &files), 1000);
        assert_eq!(files_size(&stage, &files), 3500);
        let work = d.join("work");
        let plan = space_plan(&inst, &work, 3500, 1000);
        assert_eq!(plan[0], (inst.clone(), 4500 + SPACE_RESERVE));
        assert_eq!(plan[1], (work, 1000 + SPACE_RESERVE));
        let need = 300 << 20;
        assert_eq!(short_of_space(&inst, need, need), None);
        let e = short_of_space(&inst, need - 1, need).unwrap();
        assert!(
            e.contains("свободно 299 МБ") && e.contains("не меньше 300 МБ"),
            "{e}"
        );
        assert!(e.contains("служба не останавливалась"), "{e}");
    }
}
