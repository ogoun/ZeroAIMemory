use super::*;

/// Исход одного запуска `serve`.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Exit {
    /// Код 0: посредник остановлен — надзиратель выходит.
    Stopped,
    /// `drained` (или принятый `serve` отпустил `serve.lock`): сразу новый `serve`.
    Drained,
    /// Код 4: `serve.lock` занят.
    Busy,
    /// Неудача с причиной для человека.
    Failed(String),
    /// Подлинность ответа не подтверждена: повторный запуск и завершение чужого процесса опасны.
    Fatal(String),
}

/// Запущенный `serve`.
struct Serve {
    child: Child,
    /// Строки stdout.
    lines: Receiver<String>,
    /// Последние строки stderr и поток их чтения.
    stderr: Arc<Mutex<VecDeque<String>>>,
    stderr_reader: Option<std::thread::JoinHandle<()>>,
    started: Instant,
    port: u16,
}

/// Состояние надзирателя.
pub(super) struct Supervisor {
    pub(super) paths: ProxyPaths,
    pub(super) home: PathBuf,
    pub(super) exe: PathBuf,
    pub(super) me: u32,
    /// Время создания надзирателя (`run.json` после приёма `serve` под надзор).
    pub(super) mark: StartMark,
    pub(super) background: bool,
    /// Время неудач в окне [`FAIL_WINDOW`].
    pub(super) fails: VecDeque<Instant>,
    /// Неудач подряд (номер паузы).
    pub(super) streak: usize,
    /// Прежние `serve` после `drained`: дообслуживают соединения, их только подбирают.
    pub(super) retired: Vec<Child>,
}

impl Supervisor {
    /// Цикл запусков (см. модуль).
    pub(super) fn run(&mut self) -> Result<(), CliError> {
        loop {
            let exit = match self.start() {
                Ok(serve) => self.watch(serve),
                Err(exit) => exit,
            };
            let exit = if exit == Exit::Busy {
                self.adopt()
            } else {
                exit
            };
            match exit {
                Exit::Stopped => return Ok(()),
                Exit::Drained | Exit::Busy => {}
                Exit::Fatal(reason) => {
                    log(
                        &self.paths,
                        &format!("посредник: фатальная неудача — {reason}"),
                    );
                    say(self.background, &format!("посредник памяти: {reason}"));
                    return Err(self.fail_now(&reason));
                }
                Exit::Failed(reason) => {
                    log(&self.paths, &format!("посредник: неудача — {reason}"));
                    say(self.background, &format!("посредник памяти: {reason}"));
                    if let Some(e) = self.note_failure(&reason) {
                        return Err(e);
                    }
                }
            }
        }
    }

    /// Немедленный аварийный возврат: неаутентичный HTTP-ответ нельзя лечить перезапусками.
    fn fail_now(&self, reason: &str) -> CliError {
        let f = Failed {
            reason: clean_reason(reason),
            at: now_rfc3339(),
            noted: None,
            shown_in: None,
        };
        if let Err(e) = write_state(&self.paths.failed(), &f) {
            log(&self.paths, &format!("failed.json не записан: {e}"));
        }
        if let Err(e) = autostart::uninstall() {
            log(&self.paths, &format!("автозапуск не снят: {}", e.msg));
        }
        CliError::config(format!(
            "посредник памяти остановлен: {} — агенты будут переключены на прямой путь \
             (failed.json)",
            f.reason
        ))
    }

    /// Неудача `reason`: счёт в окне; предел — `failed.json`, автозапуск снят, ошибка с кодом 1;
    /// иначе — пауза по ряду [`PAUSES`].
    fn note_failure(&mut self, reason: &str) -> Option<CliError> {
        let now = Instant::now();
        // окно — без тестового делителя (решение контроллера M9.1, модуль)
        let window = FAIL_WINDOW;
        while self
            .fails
            .front()
            .is_some_and(|t| now.duration_since(*t) > window)
        {
            self.fails.pop_front();
        }
        self.fails.push_back(now);
        self.streak += 1;
        if self.fails.len() >= FAIL_LIMIT {
            let f = Failed {
                reason: clean_reason(reason),
                at: now_rfc3339(),
                noted: None,
                shown_in: None,
            };
            if let Err(e) = write_state(&self.paths.failed(), &f) {
                log(&self.paths, &format!("failed.json не записан: {e}"));
            }
            if let Err(e) = autostart::uninstall() {
                log(&self.paths, &format!("автозапуск не снят: {}", e.msg));
            }
            return Some(CliError::config(format!(
                "посредник памяти не поднимается ({}): {FAIL_LIMIT} неудач за 2 мин — агенты \
                 будут переключены на прямой путь (failed.json)",
                f.reason
            )));
        }
        let pause = PAUSES[(self.streak - 1).min(PAUSES.len() - 1)];
        self.sleep(scaled(pause));
        None
    }

    /// Пауза с подбором прежних `serve`.
    fn sleep(&mut self, d: Duration) {
        let until = Instant::now() + d;
        while Instant::now() < until {
            self.reap();
            std::thread::sleep(TICK.min(until.saturating_duration_since(Instant::now())));
        }
    }

    /// Подобрать вышедшие прежние `serve`.
    fn reap(&mut self) {
        self.retired
            .retain_mut(|c| matches!(c.try_wait(), Ok(None)));
    }

    /// Ключ установки (его создаёт `serve`); нет — `None`.
    fn key(&self) -> Option<String> {
        control::read_key(&self.paths).ok().flatten()
    }

    /// Запустить `serve` и дождаться `ready`; иначе — исход.
    fn start(&mut self) -> Result<Serve, Exit> {
        if let Err(e) = crate::locate::home_proxy_port(&self.home) {
            log(&self.paths, &format!("настройки посредника: {e}"));
            return Err(Exit::Failed(
                "настройки ~/.zeroaimemory/config.toml не читаются ([proxy] port)".to_string(),
            ));
        }
        let mut c = Command::new(&self.exe);
        c.args(["proxy", "serve", "--supervisor-pid"])
            .arg(self.me.to_string())
            .current_dir(&self.home)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = c.spawn().map_err(|e| {
            log(
                &self.paths,
                &format!("serve не запускается ({}): {e}", self.exe.display()),
            );
            Exit::Failed(format!("zam не запускается ({})", self.exe.display()))
        })?;
        let (tx, lines) = channel();
        if let Some(out) = child.stdout.take() {
            std::thread::spawn(move || {
                for l in BufReader::new(out).lines() {
                    let Ok(l) = l else { break };
                    if tx.send(l).is_err() {
                        break;
                    }
                }
            });
        }
        let stderr = Arc::new(Mutex::new(VecDeque::new()));
        let stderr_reader = child.stderr.take().map(|err| {
            let (tail, paths) = (Arc::clone(&stderr), self.paths.clone());
            std::thread::spawn(move || read_stderr(err, &tail, &paths))
        });
        let mut s = Serve {
            child,
            lines,
            stderr,
            stderr_reader,
            started: Instant::now(),
            port: 0,
        };
        let until = Instant::now() + READY_WAIT;
        loop {
            match s.lines.recv_timeout(TICK) {
                Ok(l) => {
                    if let Some(port) = l.strip_prefix("ready ").and_then(|p| p.trim().parse().ok())
                    {
                        s.port = port;
                        s.started = Instant::now();
                        log(
                            &self.paths,
                            &format!("serve запущен: pid {}, порт {port}", s.child.id()),
                        );
                        say(
                            self.background,
                            &format!(
                                "посредник памяти работает: 127.0.0.1:{port} (pid {})",
                                s.child.id()
                            ),
                        );
                        return Ok(s);
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => std::thread::sleep(TICK),
            }
            if let Ok(Some(st)) = s.child.try_wait() {
                return Err(exit_of(&mut s, st, &self.home));
            }
            if Instant::now() >= until {
                let _ = s.child.kill();
                let _ = s.child.wait();
                return Err(Exit::Failed(
                    "посредник не ответил «ready» за 5 с".to_string(),
                ));
            }
        }
    }

    /// Надзор за запущенным `serve` до его исхода.
    fn watch(&mut self, mut s: Serve) -> Exit {
        let every = scaled(HEALTH_EVERY);
        let mut next = Instant::now() + every;
        let mut misses = 0;
        loop {
            self.reap();
            match s.lines.recv_timeout(TICK) {
                Ok(l) if l.trim() == "drained" => {
                    log(
                        &self.paths,
                        &format!(
                            "serve pid {} закрыл приём (drained): новый serve, прежний \
                             дообслуживает соединения",
                            s.child.id()
                        ),
                    );
                    self.retired.push(s.child);
                    self.streak = 0;
                    return Exit::Drained;
                }
                Ok(_) | Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => std::thread::sleep(TICK),
            }
            if let Ok(Some(st)) = s.child.try_wait() {
                return exit_of(&mut s, st, &self.home);
            }
            // проработал окно — счёт неудач и паузы с начала
            if s.started.elapsed() >= FAIL_WINDOW && (self.streak > 0 || !self.fails.is_empty()) {
                self.streak = 0;
                self.fails.clear();
            }
            if Instant::now() >= next {
                next = Instant::now() + every;
                match self.health_state(s.port) {
                    Health::Alive => misses = 0,
                    Health::Unavailable => {
                        misses += 1;
                        log(
                            &self.paths,
                            &format!(
                                "serve pid {}: /_zam/health не ответил ({misses})",
                                s.child.id()
                            ),
                        );
                    }
                    Health::Foreign => {
                        let _ = s.child.kill();
                        let _ = s.child.wait();
                        return Exit::Fatal(foreign_health(s.port));
                    }
                }
                if misses >= HEALTH_MISSES {
                    let _ = s.child.kill();
                    let _ = s.child.wait();
                    return Exit::Failed(
                        "посредник перестал отвечать на проверку /_zam/health".to_string(),
                    );
                }
            }
        }
    }

    /// Проверка `/_zam/health` на порту `port`; ключа нет — ответ не получен.
    fn health_state(&self, port: u16) -> Health {
        self.key()
            .map_or(Health::Unavailable, |k| health_check(port, &k))
    }

    /// Код 4: `serve.lock` занят. Живой свой `serve` из `run.json` ([`own`]) принимается под
    /// надзор до выхода или закрытия приёма (`serve.lock` свободен); нет такого — неудача (см.
    /// модуль).
    fn adopt(&mut self) -> Exit {
        let foreign = || Exit::Failed("serve.lock занят процессом, которого нет в run.json".into());
        let Some(mut run) = read_run(&self.paths) else {
            return foreign();
        };
        let pid = run.serve_pid;
        match own(&run, Role::Serve) {
            Owned::Own => {}
            Owned::Gone => return foreign(),
            Owned::Foreign(why) | Owned::Unverified(why) => {
                untouched(&self.paths, "serve", pid, &why);
                return foreign();
            }
        }
        log(
            &self.paths,
            &format!(
                "serve pid {pid} уже работает (порт {}): под надзором",
                run.port
            ),
        );
        run = adopted(run, self.me, self.mark, procs::host_id());
        if let Err(e) = write_run(&self.paths, &run) {
            log(&self.paths, &format!("run.json не записан: {e}"));
        }
        let every = scaled(HEALTH_EVERY);
        let mut next = Instant::now() + every;
        let mut misses = 0;
        loop {
            self.sleep(TICK);
            // приём закрыт (drain) или процесс вышел — `serve.lock` свободен
            match try_lock_file(&self.paths.serve_lock()) {
                Ok(Some(lock)) => {
                    drop(lock);
                    log(&self.paths, &format!("serve pid {pid} отпустил serve.lock"));
                    return Exit::Drained;
                }
                Ok(None) => {}
                Err(e) => {
                    return Exit::Failed(format!(
                        "блокировка ~/.zeroaimemory/proxy/serve.lock не открывается ({})",
                        e.kind()
                    ));
                }
            }
            // процесс вышел (pid мог достаться другому) — новый `serve`
            if own(&run, Role::Serve) != Owned::Own {
                return Exit::Drained;
            }
            if Instant::now() >= next {
                next = Instant::now() + every;
                match self.health_state(run.port) {
                    Health::Alive => misses = 0,
                    Health::Unavailable => misses += 1,
                    Health::Foreign => return Exit::Fatal(foreign_health(run.port)),
                }
                if misses >= HEALTH_MISSES {
                    // сверка — прямо перед завершением (решение контроллера M9.1)
                    match own(&run, Role::Serve) {
                        Owned::Own => {
                            if let Err(e) = procs::terminate(pid) {
                                log(&self.paths, &format!("serve pid {pid} не завершён: {e}"));
                            }
                        }
                        Owned::Gone => {}
                        Owned::Foreign(why) | Owned::Unverified(why) => {
                            untouched(&self.paths, "serve", pid, &why);
                        }
                    }
                    return Exit::Failed(
                        "посредник перестал отвечать на проверку /_zam/health".to_string(),
                    );
                }
            }
        }
    }
}

/// `run.json` `run` после приёма `serve` под надзор ([`Supervisor::adopt`]): pid надзирателя
/// `me`, время его создания `mark` и метка среды и загрузки `host` ([`procs::host_id`]) — тики
/// надзирателя от нынешней загрузки сверяются только при совпавшей метке (решение контроллера
/// M9.1, рецензия задачи 10).
pub(super) fn adopted(mut run: RunInfo, me: u32, mark: StartMark, host: Option<String>) -> RunInfo {
    run.supervisor_pid = Some(me);
    run.set_supervisor_mark(mark);
    run.host = host;
    run
}

/// Строки stderr `serve`: в журнал (`serve: …`, обрезаны) и в хвост для причины неудачи.
fn read_stderr(err: impl Read, tail: &Mutex<VecDeque<String>>, paths: &ProxyPaths) {
    for l in BufReader::new(err).lines() {
        let Ok(l) = l else { break };
        let l: String = l.chars().take(STDERR_LINE_MAX).collect();
        if l.trim().is_empty() {
            continue;
        }
        log(paths, &format!("serve: {l}"));
        let mut t = tail.lock().unwrap_or_else(PoisonError::into_inner);
        if t.len() >= STDERR_TAIL {
            t.pop_front();
        }
        t.push_back(l);
    }
}

/// Исход вышедшего `serve` по коду и stderr.
fn exit_of(s: &mut Serve, st: ExitStatus, home: &Path) -> Exit {
    if let Some(h) = s.stderr_reader.take() {
        let _ = h.join();
    }
    match st.code() {
        Some(0) => Exit::Stopped,
        Some(c) if c == i32::from(EXIT_CONFLICT) => Exit::Busy,
        code => {
            let text = s
                .stderr
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .iter()
                .cloned()
                .collect::<Vec<_>>()
                .join("\n");
            let port = crate::locate::home_proxy_port(home).ok();
            Exit::Failed(reason_of(code, &text, port))
        }
    }
}

/// Причина неудачи `serve` для человека (решение контроллера M9.1): код 1 различается по тексту
/// stderr `text`, сам текст в причину не попадает (без секретов); `port` — `[proxy] port`.
pub fn reason_of(code: Option<i32>, text: &str, port: Option<u16>) -> String {
    let port = port.map_or_else(|| "посредника".to_string(), |p| format!("127.0.0.1:{p}"));
    if code == Some(i32::from(EXIT_CONFIG)) {
        if text.contains("не занял порт") {
            return format!(
                "порт {port} занят другой программой — смените [proxy] port в \
                 ~/.zeroaimemory/config.toml"
            );
        }
        if text.contains("ключ установки посредника") || text.contains("proxy/key")
        {
            return "ключ посредника ~/.zeroaimemory/proxy/key не читается".to_string();
        }
        if text.contains("блокировка") {
            return "блокировка ~/.zeroaimemory/proxy/serve.lock не открывается".to_string();
        }
        if text.contains("[proxy] port") || text.contains("config.toml") {
            return "настройки ~/.zeroaimemory/config.toml не читаются ([proxy] port)".to_string();
        }
        if text.contains("поток приёма") {
            return "поток приёма посредника упал".to_string();
        }
    }
    match code {
        Some(c) => format!("посредник завершился с кодом {c}"),
        None => "посредник завершился аварийно".to_string(),
    }
}

/// Причина для `failed.json`: без управляющих символов, не длиннее [`REASON_MAX`] символов.
pub(super) fn clean_reason(r: &str) -> String {
    let r: String = r
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(REASON_MAX)
        .collect();
    if r.trim().is_empty() {
        "причина не записана".to_string()
    } else {
        r.trim().to_string()
    }
}
