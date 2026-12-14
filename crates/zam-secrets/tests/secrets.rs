//! Сканер секретов §7.6: правила, отсутствие ложных срабатываний на идентификаторах,
//! маскирование только значения, property-тест целостности текста.
//!
//! Тестовые «секреты» собираются из частей во время выполнения: в исходниках нет строк,
//! похожих на настоящие ключи (сканеры утечек репозитория).

mod common;

use common::{hex, rnd};
use proptest::prelude::*;
use zam_secrets::{
    Mark, SECRET_MARK, SecretKind, mask_flags, mask_secrets, mask_text, scan_flags_in_code,
    scan_secrets,
};

/// Шаблон фикстуры цепочки «пароль в URL ↔ ключ-значение» (`common::expand`).
const DEPTH_FIXTURE: &str = include_str!("fixtures/scan_depth_capped.txt");

fn kinds(text: &str) -> Vec<SecretKind> {
    scan_secrets(text).into_iter().map(|h| h.kind).collect()
}

fn one(text: &str) -> SecretKind {
    let k = kinds(text);
    assert_eq!(k.len(), 1, "ожидался один хит в {text:?}: {k:?}");
    k[0]
}

#[test]
fn detects_each_rule() {
    let up = |n, s| {
        rnd(n, s)
            .to_ascii_uppercase()
            .replace(|c: char| !c.is_ascii_alphanumeric(), "A")
    };
    // AWS
    let aws = format!("{}{}", "AK", "IA") + &up(16, 1);
    assert!(matches!(
        one(&format!("key {aws} end")),
        SecretKind::KnownPrefix("aws")
    ));
    let aws2 = format!("{}{}", "AS", "IA") + &up(16, 2);
    assert!(matches!(one(&aws2), SecretKind::KnownPrefix("aws")));
    // GitHub
    for p in ["ghp", "gho", "ghu", "ghs", "ghr"] {
        let t = format!("{p}_{}", rnd(36, 3));
        assert!(
            matches!(one(&format!("x {t}")), SecretKind::KnownPrefix("github")),
            "{p}"
        );
    }
    let pat = format!("github{}pat_{}", "_", rnd(70, 4));
    assert!(matches!(one(&pat), SecretKind::KnownPrefix("github")));
    // GitLab, Slack, sk-, Google
    assert!(matches!(
        one(&format!("gl{}-{}", "pat", rnd(24, 5))),
        SecretKind::KnownPrefix("gitlab")
    ));
    assert!(matches!(
        one(&format!("xo{}-{}", "xb", "1234567890-abcdefghij")),
        SecretKind::KnownPrefix("slack")
    ));
    assert!(matches!(
        one(&format!("s{}-{}", "k", rnd(30, 6))),
        SecretKind::KnownPrefix("api")
    ));
    assert!(matches!(
        one(&format!("s{}-ant-{}", "k", rnd(30, 7))),
        SecretKind::KnownPrefix("api")
    ));
    assert!(matches!(
        one(&format!("AI{}{}", "za", rnd(35, 8))),
        SecretKind::KnownPrefix("google")
    ));
    // Hugging Face, npm, SendGrid (ревью задачи 5 M5.6, M8)
    assert!(matches!(
        one(&format!("token {}{}", "hf_", rnd(34, 30))),
        SecretKind::KnownPrefix("huggingface")
    ));
    assert!(matches!(
        one(&format!("authToken {}{}", "npm_", rnd(36, 31))),
        SecretKind::KnownPrefix("npm")
    ));
    assert!(matches!(
        one(&format!("key {}.{}.{}", "SG", rnd(22, 32), rnd(43, 33))),
        SecretKind::KnownPrefix("sendgrid")
    ));
    // токен ZeroAIMemory (формат zam_core::token)
    let zam = format!("za{}_{}", "m", rnd(40, 9));
    assert!(matches!(
        one(&format!("Authorization: Bearer {zam}")),
        SecretKind::KnownPrefix("zeroaimemory")
    ));
    // JWT
    let jwt = format!("eyJ{}.{}.{}", rnd(20, 10), rnd(30, 11), rnd(20, 12));
    assert_eq!(one(&format!("Bearer {jwt}")), SecretKind::Jwt);
    // закрытый ключ
    let pk = format!(
        "-----BEGIN {} PRIVATE KEY-----\n{}\n-----END {} PRIVATE KEY-----",
        "RSA",
        rnd(64, 13),
        "RSA"
    );
    assert_eq!(one(&pk), SecretKind::PrivateKey);
    // ключ-значение
    assert_eq!(one("password = hunter2hunter2"), SecretKind::KeyValue);
    assert_eq!(one("api_key: abcdef123456"), SecretKind::KeyValue);
    assert_eq!(
        one(r#"{"client_secret": "s3cr3t-value"}"#),
        SecretKind::KeyValue
    );
    // пароль в URL
    assert_eq!(
        one("postgres://admin:s3cr3tpw@db.example.org:5432/app"),
        SecretKind::UrlPassword
    );
    // высокая энтропия
    let he = rnd(40, 14);
    assert!(
        he.bytes().any(|b| b.is_ascii_lowercase()) && he.bytes().any(|b| b.is_ascii_uppercase())
    );
    assert_eq!(one(&format!("value {he} here")), SecretKind::HighEntropy);
}

#[test]
fn ignores_identifiers() {
    let sha1 = "9fceb02d0ae598e95dc970b74767f19372d61af8";
    let sha256 = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
    let uuid = "550e8400-e29b-41d4-a716-446655440000";
    let uuid_up = "550E8400-E29B-41D4-A716-446655440000";
    let id = zam_core::Id::new().to_string();
    let url = "https://example.com/search/results/page?q=rust+regex&utm_source=newsletter&ref=abcdefghijklmnopqrstuvwxyz0123456789ABCD";
    let samples = [
        format!("commit {sha1} fixes"),
        format!("sha256:{sha256}"),
        format!("sha256 {}", sha256.to_ascii_uppercase()),
        format!("id {uuid} / {uuid_up}"),
        format!("node {id} и ещё {id}"),
        format!("ссылка {url}"),
        format!("log: 2026-01-01T10:00:00Z hash={sha1} blake3={sha256}"),
        format!("integrity sha512-{}", rnd(86, 20)),
        "password=<your-password>".to_string(),
        "token: ${TOKEN}".to_string(),
        "secret = {{ vault.secret }}".to_string(),
        "api_key: ********".to_string(),
        "password: xxxxxxxx".to_string(),
        "password: changeme".to_string(),
        "token: Example".to_string(),
        "password: $DB_PASSWORD".to_string(),
        "src/components/UserProfileCard/Details2/ProfileCardDetailsView.tsx".to_string(),
        "ВерблюжийРегистрДлинныйИдентификаторБезЦифр".to_string(),
        // имена с префиксами новых правил — не секреты
        "fn hf_model_loader_from_pretrained_v2() npm_package_version SG.Config.load".to_string(),
        "pub fn handle_incoming_websocket_message_v2(&self) -> useQueryClientInvalidationOnMount2x"
            .to_string(),
        "обычный текст про токены и пароли: без значений".to_string(),
    ];
    for s in &samples {
        assert!(
            scan_secrets(s).is_empty(),
            "ложное срабатывание: {s:?} -> {:?}",
            scan_secrets(s)
        );
        assert_eq!(&mask_text(s), s);
    }
    // base32-id: все 26 символов Crockford, много раз подряд
    for _ in 0..200 {
        let id = zam_core::Id::new().to_string();
        assert!(scan_secrets(&id).is_empty(), "{id}");
    }
}

#[test]
fn masks_only_value_in_key_value() {
    let t = "config:\n  password = hunter2hunter2 # prod\nnext line";
    let hits = scan_secrets(t);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].line, 2);
    assert_eq!(&t[hits[0].range.clone()], "hunter2hunter2");
    let m = mask_secrets(t, &hits);
    assert_eq!(
        m,
        format!("config:\n  password = {SECRET_MARK} # prod\nnext line")
    );
    // значение в кавычках: кавычки остаются
    assert_eq!(
        mask_text(r#"db_password: "p@ssw0rd-123""#),
        format!(r#"db_password: "{SECRET_MARK}""#)
    );
    // пароль в URL — только пароль
    assert_eq!(
        mask_text("redis://user:topsecret99@host:6379/0"),
        format!("redis://user:{SECRET_MARK}@host:6379/0")
    );
}

#[test]
fn url_token_boundary_in_one_line_json() {
    // URL рядом не должен «закрывать» энтропийное правило для соседнего ключа
    let k = rnd(40, 60);
    let t = format!(r#"{{"url":"https://a.example/c","k":"{k}"}}"#);
    let hits = scan_secrets(&t);
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert_eq!(&t[hits[0].range.clone()], k);
    // а кандидат внутри самого URL по-прежнему не маскируется
    let url = format!("(https://a.example/{}/x)", rnd(40, 61));
    assert!(scan_secrets(&url).is_empty());
}

#[test]
fn minor_rules() {
    // пользователь в URL может быть пустым
    assert_eq!(
        mask_text("redis://:pw123456@host:6379"),
        format!("redis://:{SECRET_MARK}@host:6379")
    );
    // значение в кавычках — до закрывающей кавычки
    assert_eq!(
        mask_text(r#"password: "correct horse battery" ok"#),
        format!(r#"password: "{SECRET_MARK}" ok"#)
    );
    // расширенный словарь ключей
    for k in ["secret_key", "SECRET_KEY", "signing_key", "private-key"] {
        assert_eq!(
            one(&format!("{k} = abcdef123456")),
            SecretKind::KeyValue,
            "{k}"
        );
    }
    // пути и короткие числа — не секреты
    for t in [
        "password=/etc/ssl/private.pem",
        "token: ~/.config/tok",
        "token=100000",
        "pwd=12345678901",
    ] {
        assert!(scan_secrets(t).is_empty(), "{t}");
    }
    // длинные числа — по-прежнему значение
    assert_eq!(one("password=123456789012"), SecretKind::KeyValue);
}

#[test]
fn private_key_block_whole() {
    let body = rnd(64, 30);
    let t = format!(
        "до\n-----BEGIN OPENSSH PRIVATE KEY-----\n{body}\n{body}\n-----END OPENSSH PRIVATE KEY-----\nпосле"
    );
    let hits = scan_secrets(&t);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].kind, SecretKind::PrivateKey);
    assert_eq!(hits[0].line, 2);
    assert_eq!(mask_secrets(&t, &hits), format!("до\n{SECRET_MARK}\nпосле"));
    // обрезанный блок без END: заголовок и строки base64, текст после остаётся
    let t2 = format!("-----BEGIN PRIVATE KEY-----\n{body}\n\nобычный текст");
    assert_eq!(mask_text(&t2), format!("{SECRET_MARK}\n\nобычный текст"));
}

#[test]
fn lines_and_order() {
    let a = format!("gh{}_{}", "p", rnd(36, 40));
    let t = format!("a\nb {a}\n\npassword=abcdefgh\n");
    let hits = scan_secrets(&t);
    assert_eq!(hits.iter().map(|h| h.line).collect::<Vec<_>>(), [2, 4]);
    assert!(hits[0].range.end <= hits[1].range.start);
    // повторная маскировка ничего не находит
    assert!(scan_secrets(&mask_secrets(&t, &hits)).is_empty());
}

/// Имя перед замаскированным значением (`<имя>=<значение>`, значение — по правилу
/// ключ-значение) проверяется в первом же проходе: повторная маскировка ничего не меняет
/// (находка proptest `mask_text_idempotent`, прежде `mask_is_idempotent`, финальная волна M3).
#[test]
fn name_before_masked_value_idempotent() {
    for t in [
        "0aaaaA0AabA010B3TC1EFG42HebcfIgDpassword=abcdef123".to_string(),
        format!("x {}password=abcdef123 y", rnd(40, 41)),
        "short=1 password=abcdef123".to_string(),
    ] {
        let once = mask_text(&t);
        assert_eq!(mask_text(&once), once, "{t}");
    }
    // короткое имя не трогается: только значение
    assert_eq!(
        mask_text("password=abcdef123"),
        format!("password={SECRET_MARK}")
    );
}

/// Плата за идемпотентность (ревью финальной волны, M-5): имя слева от замаскированного
/// значения проверяется правилом энтропии в первом же проходе. Типичные длинные имена
/// (`UPPER_SNAKE_CASE`, CamelCase без цифр) не маскируются — у них нет строчных или цифр, —
/// а длинное имя со всеми классами символов и высокой энтропией маскируется (раньше это делал
/// второй проход).
#[test]
fn long_name_left_of_masked_value() {
    for name in [
        "DATABASE_CONNECTION_POOL_PRIMARY_PASSWORD",
        "SERVICE_ACCOUNT_2_FOR_REGION_EU_1_PASSWORD",
        "MyVeryLongServiceAccountConfigurationPassword",
    ] {
        let t = format!("{name}=hunter2secret");
        assert_eq!(mask_text(&t), format!("{name}={SECRET_MARK}"), "{name}");
    }
    let random = format!("{}password", rnd(32, 42));
    assert_eq!(
        mask_text(&format!("{random}=hunter2secret")),
        format!("{SECRET_MARK}{SECRET_MARK}"),
        "имя-случайная строка маскируется вместе с разделителем"
    );
}

#[test]
fn overlapping_rules_merge() {
    // токен ZeroAIMemory в значении `token=`: один хит, значение маскируется целиком
    let zam = format!("za{}_{}", "m", rnd(40, 50));
    let t = format!("token={zam}");
    let hits = scan_secrets(&t);
    assert_eq!(hits.len(), 1);
    assert_eq!(mask_secrets(&t, &hits), format!("token={SECRET_MARK}"));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(500))]

    /// Любой текст: без паники, диапазоны упорядочены и на границах UTF-8, вне диапазонов
    /// байты не меняются.
    #[test]
    fn scan_mask_integrity(
        parts in proptest::collection::vec(
            prop_oneof![
                "[ -~]{0,40}",
                "\\PC{0,20}",
                Just("password=abcdef123".to_string()),
                Just("-----BEGIN PRIVATE KEY-----".to_string()),
                Just("\n".to_string()),
                "[A-Za-z0-9]{32,60}",
                Just("postgres://u:pw12345@h/".to_string()),
            ],
            0..12,
        )
    ) {
        let text = parts.concat();
        let hits = scan_secrets(&text);
        let mut pos = 0;
        let mut masked_expected = String::new();
        for h in &hits {
            prop_assert!(h.range.start >= pos && h.range.end > h.range.start);
            prop_assert!(h.range.end <= text.len());
            prop_assert!(text.is_char_boundary(h.range.start) && text.is_char_boundary(h.range.end));
            prop_assert_eq!(h.line, 1 + text[..h.range.start].matches('\n').count());
            masked_expected.push_str(&text[pos..h.range.start]);
            masked_expected.push_str(SECRET_MARK);
            pos = h.range.end;
        }
        masked_expected.push_str(&text[pos..]);
        prop_assert_eq!(mask_secrets(&text, &hits), masked_expected);
    }

    /// Повторная маскировка ничего не меняет (задача 3 M7.1: для любого текста — и на цепочках
    /// «пароль в URL ↔ ключ-значение», и на правилах M7.1: русские слова-ключи, Digest).
    #[test]
    fn mask_text_idempotent(
        parts in proptest::collection::vec(
            prop_oneof![
                // атомы генератора входа упора (`common::atoms`) и звено цепочки фикстуры
                proptest::sample::select(common::atoms()).prop_map(|a| common::expand(&a)),
                Just(common::expand(DEPTH_FIXTURE.trim_end())),
                Just("\"pwd=:`@".to_string()),
                Just("токен: ".to_string()),
                Just("паролем `".to_string()),
                Just("ключ API = ".to_string()),
                Just(common::hex(64, 5)),
                Just("Authorization: Digest username=\"u\", response=\"".to_string()),
                "[ -~]{0,40}",
                "\\PC{0,20}",
                Just("password=abcdef123".to_string()),
                Just("token: \"two words here\"".to_string()),
                Just("-----BEGIN PRIVATE KEY-----".to_string()),
                Just("
".to_string()),
                "[A-Za-z0-9=]{32,60}",
                Just("postgres://u:pw12345@h/".to_string()),
                Just(SECRET_MARK.to_string()),
                // круг правок 3 задачи 6: метка с номером — уже замаскированное место
                Just("‹secret-3›".to_string()),
                Just("‹secret-12›@".to_string()),
                Just("‹secret-0a1b2c-3›".to_string()),
                Just("password (стенд) = ".to_string()),
                Just(format!("hf_{}", rnd(34, 40))),
                Just(format!("SG.{}.{}", rnd(22, 41), rnd(43, 42))),
                Just(format!("npm_{}", rnd(36, 43))),
                // ревью b854b22, I2: маска одного правила меняет контекст другого (URL-пароль
                // после маски энтропии или закрытого ключа, ключи после буквы)
                "[A-Za-z0-9=/,:@\"]{1,10}",
                "[A-Za-z0-9/]{32,60}",
                Just("s://".to_string()),
                Just(":hunter22@".to_string()),
                Just(",".to_string()),
                Just("A".to_string()),
                Just(format!("gh{}_{}", "p", rnd(36, 44))),
                Just(format!("{}{}", "AK", "IA") + &rnd(16, 45).to_ascii_uppercase()),
                Just(format!("ey{}{}.{}.{}", "J", rnd(20, 46), rnd(30, 47), rnd(20, 48))),
                Just(format!("xo{}-{}", "xb", rnd(20, 49))),
                // ревью задачи 15b, I1: значение в обратных кавычках
                Just("password=`hunter2hunter2`".to_string()),
                Just("`".to_string()),
            ],
            0..14,
        )
    ) {
        let text = parts.concat();
        let once = mask_text(&text);
        prop_assert_eq!(mask_text(&once), once);
    }

    /// Круг правок 1 задачи 5 M7.1: идемпотентность и с флагами командной строки внутри кода —
    /// заборы, обратные кавычки, переносы `\`, команды с воротами и без, вместе с атомами прочих
    /// правил (маска одного меняет контекст другого и границы спанов).
    #[test]
    fn mask_text_idempotent_code_flags(
        parts in proptest::collection::vec(
            prop_oneof![
                Just("```".to_string()),
                Just("```sh\n".to_string()),
                Just("~~~\n".to_string()),
                Just("`".to_string()),
                Just("``".to_string()),
                Just("\n".to_string()),
                Just(" \\\n".to_string()),
                Just("mysql ".to_string()),
                Just("curl ".to_string()),
                Just("-uroot ".to_string()),
                Just("-pS3cret9x".to_string()),
                Just("-p'a b'".to_string()),
                Just("-u admin:p4ss".to_string()),
                Just("--user=adm:p4ss ".to_string()),
                Just("--password \"x y\"".to_string()),
                Just("--token=abc123def".to_string()),
                Just("Authorization: Bearer abcdef123".to_string()),
                Just("X-Api-Key: ".to_string()),
                Just("$TOKEN".to_string()),
                Just(" https://u:pw12345@h/ ".to_string()),
                Just("password=abcdef123".to_string()),
                Just(SECRET_MARK.to_string()),
                Just("‹secret-7›".to_string()),
                Just(format!("gh{}_{}", "p", rnd(36, 44))),
                // круг правок 2: цитаты, многострочный инлайн-код, одиночный `\r`, заглушки,
                // JSON-заголовок, подстановка `$(…)`
                Just("> ".to_string()),
                Just("> ```sh\n".to_string()),
                Just("`mysql -uroot\n-pS3cret9x`".to_string()),
                Just("\r".to_string()),
                Just("\n\n".to_string()),
                Just("--token TOKEN ".to_string()),
                Just("{\"Authorization\": \"Bearer abcdef123\"}".to_string()),
                Just("$(".to_string()),
                Just(")".to_string()),
                "[A-Za-z0-9=/,:@\"' -]{1,12}",
                "\\PC{0,8}",
            ],
            0..16,
        )
    ) {
        let text = parts.concat();
        let once = mask_text(&text);
        prop_assert_eq!(mask_text(&once), once);
    }
}

/// Бюджет на коде Markdown (профиль runbook): в каждом разделе — inline-спаны в прозе и блок
/// ```` ```sh ```` с командами (флаги с воротами и без: `-p 8080`, `-u 1000:1000`, `curl -s`,
/// перенос `\`), в каждом пятом — ещё `mysql -uroot -p<пароль>` и `curl -u admin:<пароль>`
/// (≈ 120 находок на 100 КБ). Правило флагов в коде (круг правок 1 задачи 5 M7.1) проходит
/// участки кода одним буфером: не больше 2 мс на 100 КБ (release). `cargo test -p zam-secrets
/// --release --test secrets -- --ignored bench_scan_100kb_code --nocapture`.
#[test]
#[ignore]
fn bench_scan_100kb_code() {
    let mut text = String::new();
    let mut i = 0u64;
    while text.len() < 100 * 1024 {
        let creds = if i.is_multiple_of(5) {
            format!("mysql -uroot -pS3cret{i} db\ncurl -s -u admin:p4ss{i} https://example.com/a\n")
        } else {
            String::new()
        };
        text.push_str(&format!(
            "## Шаг {i}\n\nЗапуск — `cargo test -p zam-cli` и `ls -la /var/log`, порт `-p 8080`.\n\n\
             ```sh\n{creds}mysql --version\ncurl -s https://example.com/health\n\
             docker run -u 1000:1000 -p 8080:80 image \\\n  --name app{i}\nls -la\n```\n\n"
        ));
        i += 1;
    }
    assert!(!scan_secrets(&text).is_empty());
    let n = 20;
    let t = std::time::Instant::now();
    for _ in 0..n {
        std::hint::black_box(scan_secrets(&text));
    }
    let per = t.elapsed() / n;
    println!("scan_secrets (код): {per:?} на {} байт", text.len());
    assert!(
        per <= std::time::Duration::from_millis(2),
        "бюджет 2 мс превышен: {per:?}"
    );
}

/// Бюджет: не больше 2 мс на 100 КБ (только release). `cargo test -p zam-secrets --release
/// --test secrets -- --ignored bench_scan_100kb --nocapture`.
#[test]
#[ignore]
fn bench_scan_100kb() {
    let mut text = String::new();
    let mut i = 0u64;
    while text.len() < 100 * 1024 {
        text.push_str(&format!(
            "Заметка {i}: коммит 9fceb02d0ae598e95dc970b74767f19372d61af8, см. https://example.com/a/b?c=d&e=f \
             password=<your-password> и немного обычного текста про архитектуру памяти, id {}.\n",
            zam_core::Id::new()
        ));
        i += 1;
    }
    scan_secrets(&text); // прогрев ленивых регулярных выражений
    let n = 20;
    let t = std::time::Instant::now();
    for _ in 0..n {
        std::hint::black_box(scan_secrets(&text));
    }
    let per = t.elapsed() / n;
    println!("scan_secrets: {per:?} на {} байт", text.len());
    assert!(per.as_millis() <= 2, "бюджет 2 мс превышен: {per:?}");
}

/// Бюджет на плотной русской прозе со словами-ключами без находок (ревью задачи 3 M7.1, Minor 1:
/// русское правило не должно отключать префильтр литералов): не больше 2 мс на 100 КБ (release).
/// `cargo test -p zam-secrets --release --test secrets -- --ignored bench_scan_100kb_ru
/// --nocapture`.
#[test]
#[ignore]
fn bench_scan_100kb_ru() {
    let mut text = String::new();
    let mut i = 0u64;
    while text.len() < 100 * 1024 {
        text.push_str(&format!(
            "Заметка {i}: токен и пароль хранятся в Vault, секрет не пишем; токенов: 1500, \
             ключ идемпотентности: abc123, тип токена: opaque, пароль: хранится, API-ключ: \
             managed, обычный текст про архитектуру памяти.\n"
        ));
        i += 1;
    }
    assert!(scan_secrets(&text).is_empty(), "проза без находок");
    let n = 20;
    let t = std::time::Instant::now();
    for _ in 0..n {
        std::hint::black_box(scan_secrets(&text));
    }
    let per = t.elapsed() / n;
    println!(
        "scan_secrets (русская проза): {per:?} на {} байт",
        text.len()
    );
    assert!(
        per <= std::time::Duration::from_millis(2),
        "бюджет 2 мс превышен: {per:?}"
    );
}

/// Бюджет на прозаических значениях после косвенных форм — число или имя алгоритма у каждого
/// ключа («Хэш пароля: 12345 » подряд, ≈ 3 700 совпадений на 100 КБ; ревью круга 4: нормализация
/// белого списка на каждый вызов стоила ≈ 10 мс): не больше 2 мс на 100 КБ (release).
/// `cargo test -p zam-secrets --release --test secrets -- --ignored bench_scan_100kb_ru_values
/// --nocapture`.
#[test]
#[ignore]
fn bench_scan_100kb_ru_values() {
    for unit in ["Хэш пароля: 12345 ", "Хэш пароля: SHA-256 "] {
        let text = unit.repeat(100 * 1024 / unit.len() + 1);
        assert!(scan_secrets(&text).is_empty(), "проза без находок: {unit}");
        let n = 20;
        let t = std::time::Instant::now();
        for _ in 0..n {
            std::hint::black_box(scan_secrets(&text));
        }
        let per = t.elapsed() / n;
        println!("scan_secrets ({unit:?}): {per:?} на {} байт", text.len());
        assert!(
            per <= std::time::Duration::from_millis(2),
            "бюджет 2 мс превышен: {per:?}"
        );
    }
}

/// Ревью задачи 3 M7.1, Minor 2: сканер работает по сырому Markdown — разметка вокруг слова-ключа
/// (`**Пароль:**`, `**Пароль**:`, `*token*:`, `__Пароль__:`) и кавычки `«»`/`"` вокруг него не
/// мешают, у русских и английских ключей. Таблицы (`| Пароль | X |`) — нет (→ M7, отдельная
/// задача, журнал этапа).
#[test]
fn markdown_key_labels_masked() {
    let pw = ["Sx9", "kQ2", "vLm", "7Rt"].concat();
    let m = SECRET_MARK;
    for (t, want) in [
        (format!("**Пароль:** {pw}"), format!("**Пароль:** {m}")),
        (format!("**Пароль**: {pw}"), format!("**Пароль**: {m}")),
        (format!("__Токен__: {pw}"), format!("__Токен__: {m}")),
        (format!("«Токен»: {pw}"), format!("«Токен»: {m}")),
        (
            format!("\"секрет\": \"{pw}\""),
            format!("\"секрет\": \"{m}\""),
        ),
        (
            format!("- *ключ API*: `{pw}`"),
            format!("- *ключ API*: `{m}`"),
        ),
        (format!("**Password:** {pw}"), format!("**Password:** {m}")),
        (format!("*token*: {pw}"), format!("*token*: {m}")),
        (format!("__api_key__ = {pw}"), format!("__api_key__ = {m}")),
    ] {
        assert_eq!(one(&t), SecretKind::KeyValue, "{t}");
        assert_eq!(mask_text(&t), want, "{t}");
        assert_eq!(mask_text(&want), want, "идемпотентно: {t}");
    }
    // разметка без значения и проза — по-прежнему не секреты
    for t in [
        "**Пароль:** хранится в Vault",
        "**Тип токена:** Bearer",
        "*token*: <your-token>",
    ] {
        assert!(scan_secrets(t).is_empty(), "{t}: {:?}", scan_secrets(t));
    }
}

/// Регрессия (CI 41605984321): `://` замаскированного значения не должен скрывать длинное имя
/// слева только в первом проходе.
#[test]
fn name_left_of_masked_url_value_idempotent() {
    let name = "a020abAb0bC0e13h2cA45aaf6cgDEi1B";
    for tail in [
        "password=abcdef123postgres://u:pw12345@h/",
        "password=abcdef123password=abcdef123postgres://u:pw12345@h/",
    ] {
        let t = format!("{name}{tail}");
        let once = mask_text(&t);
        assert_eq!(mask_text(&once), once, "{t}");
    }
}

/// Полный прогон перед слиянием M5.6 (`mask_text_idempotent`, прежде `mask_is_idempotent`; seed
/// `cc ef3a6e…`): ключ вплотную после буквы (`Ahf_<34>`, граница слова правила префикса не
/// срабатывает — ловит правило энтропии), дальше в том же URL-токене — `password=…postgres://…`.
/// Первый проход видел `://` ещё не замаскированного значения и отбрасывал кандидата как часть
/// URL, второй — уже нет: ключ уходил открытым. Правило энтропии смотрит на текст, каким его
/// увидит повторный проход.
#[test]
fn key_glued_after_letter_before_masked_url_value() {
    let tail = format!("{SECRET_MARK}password=abcdef123postgres://u:pw12345@h/");
    let keys = [
        // тело — как у генератора `mask_text_idempotent` (`rnd(34, 40)`)
        format!("{}_{}", "hf", rnd(34, 40)),
        format!("{}_{}", "hf", rnd(34, 70)),
        format!("gh{}_{}", "p", rnd(36, 71)),
        format!("np{}_{}", "m", rnd(36, 72)),
        format!("za{}_{}", "m", rnd(40, 73)),
        format!("AI{}{}", "za", rnd(35, 74)),
        format!("s{}-{}", "k", rnd(40, 75)),
        format!("xo{}-{}", "xb", rnd(40, 76)),
        format!("gl{}-{}", "pat", rnd(40, 77)),
        format!("github{}pat_{}", "_", rnd(70, 78)),
        format!("ey{}{}.{}.{}", "J", rnd(20, 79), rnd(30, 80), rnd(20, 81)),
        format!("{}.{}.{}", "SG", rnd(22, 82), rnd(43, 83)),
        format!("{}{}", "AK", "IA") + &rnd(16, 84).to_ascii_uppercase(),
    ];
    for lead in ["A", "7", "x "] {
        for key in &keys {
            for t in [
                format!("{lead}{key}{tail}"),
                format!("{lead}{key} {tail}"),
                format!("{lead}{key}{tail} x"),
            ] {
                let once = mask_text(&t);
                assert_eq!(mask_text(&once), once, "{t}");
            }
        }
    }
    // исходный вход: ключ маскируется с первого прохода
    let key = &keys[0];
    let once = mask_text(&format!("A{key}{tail}"));
    assert!(!once.contains(&key[3..]), "{once}");
    assert_eq!(
        once,
        format!("{SECRET_MARK}{SECRET_MARK}password={SECRET_MARK}")
    );
}

/// Ревью b854b22, I1: правило энтропии по виду с масками видит только обрывки между ними —
/// находки по исходному тексту остаются (base64 с `AKIA…` внутри, хвост за `hf_<34>`).
#[test]
fn entropy_over_text_kept_with_masks() {
    let aws = format!("{}{}{}", "AK", "IA", rnd(16, 23).to_ascii_uppercase());
    let b64 = format!("{}+{aws}/{}", rnd(14, 22), rnd(14, 24));
    let hf = format!("{}_{}{}", "hf", rnd(34, 20), rnd(12, 21));
    for v in [b64, hf] {
        let t = format!("k {v} y");
        let once = mask_text(&t);
        assert_eq!(once, format!("k {SECRET_MARK} y"), "{t}");
        assert_eq!(mask_text(&once), once, "{t}");
    }
}

/// Ревью b854b22, I2: маска энтропии или закрытого ключа убирает из имени пользователя URL
/// `/`, `"`, `,` — пароль находится в первом же проходе (скан до неподвижной точки).
#[test]
fn url_password_after_other_mask_first_pass() {
    let cases = [
        (format!("s://x,Ab/{}:hunter22@h", rnd(40, 1)), "hunter22"),
        (
            format!("redis://x\"Q/{}:Sup3rPass@host", rnd(40, 2)),
            "Sup3rPass",
        ),
        (
            "s://-----BEGIN PRIVATE KEY-----:hunter22@".to_string(),
            "hunter22",
        ),
    ];
    for (t, pw) in cases {
        let once = mask_text(&t);
        assert!(!once.contains(pw), "{t} -> {once}");
        assert_eq!(mask_text(&once), once, "{t}");
    }
}

/// Ревью b854b22, M1: цепочка `<имя>=<значение> ` (текст вложений) — линейно: проверки имени
/// перед маской перебирают только находки текущего кандидата.
#[test]
fn name_value_chain_linear() {
    let unit = format!("{}={} ", rnd(10, 9), rnd(40, 10));
    let time = |mb: usize| {
        let t = unit.repeat(mb * 1_000_000 / unit.len());
        let t0 = std::time::Instant::now();
        let hits = scan_secrets(&t);
        let el = t0.elapsed();
        assert_eq!(hits.len(), t.len() / unit.len());
        el
    };
    time(1); // прогрев ленивых регулярных выражений
    let (t1, t2) = (time(1), time(2));
    eprintln!("цепочка имя=значение: 1 МБ {t1:?}, 2 МБ {t2:?}");
    // квадратичная (до правки) — ×4 и секунды в debug; линейная — ×2
    assert!(
        t2 < t1 * 3 + std::time::Duration::from_millis(300),
        "{t1:?} / {t2:?}"
    );
}

/// Ревью задачи 9A, M2: ключи вплотную друг к другу (`SG.…hf_…`, `ghp_…ghp_…`, `AKIA…npm_…`)
/// — находки сканера (детекторы, нарезка) покрывают оба ключа целиком, маскировка — одним
/// проходом. Пересекающиеся находки (правило энтропии) сливаются в одну.
#[test]
fn glued_keys_each_detected() {
    let up = rnd(16, 50).to_ascii_uppercase();
    let cases = [
        (
            format!("SG.{}.{}", rnd(22, 51), rnd(43, 52)),
            format!("hf_{}", rnd(34, 53)),
        ),
        (
            format!("ghp_{}", rnd(36, 54)),
            format!("ghp_{}", rnd(36, 55)),
        ),
        (format!("AKIA{up}"), format!("npm_{}", rnd(36, 56))),
        // второй ключ — только правило префикса (нижний регистр без цифр — не энтропия)
        (
            format!("AKIA{up}"),
            format!("hf_{}", &"abcdefghij".repeat(4)[..34]),
        ),
    ];
    for (a, b) in cases {
        let t = format!("x {a}{b} y");
        let hits = scan_secrets(&t);
        let covered = |at: usize| hits.iter().any(|h| h.range.contains(&at));
        assert!((2..2 + a.len() + b.len()).all(covered), "{t}: {hits:?}");
        let once = mask_text(&t);
        assert!(!once.contains(&a) && !once.contains(&b[3..]), "{once}");
        assert_eq!(mask_text(&once), once, "{t}");
    }
}

/// Повторное ревью 9A: жадный хвост правила (Slack `xox…-[A-Za-z0-9-]{10,}`) съедает начало
/// следующего ключа (`hf`) — ключ всё равно находится (тело без энтропии: ловит только правило
/// префикса); JWT вплотную за ключом (`ghp_<36>eyJ…`) — тоже, одной маской: кандидат энтропии
/// по исходному тексту покрывает оба (ревью b854b22, I1).
#[test]
fn glued_after_greedy_tail_and_jwt() {
    let low = "abcdefghij".repeat(4);
    let cases = [
        (
            format!("xo{}-{}", "xb", "1234567890"),
            format!("hf_{}", &low[..34]),
        ),
        (
            format!("xo{}-{}", "xp", "abcdefghijklmn"),
            format!("npm_{}", &low[..36]),
        ),
        (
            format!("ghp_{}", rnd(36, 60)),
            format!("ey{}{}.{}.{}", "J", rnd(20, 61), rnd(30, 62), rnd(20, 63)),
        ),
    ];
    for (a, b) in cases {
        let t = format!("x {a}{b} y");
        let hits = scan_secrets(&t);
        let covered = |at: usize| hits.iter().any(|h| h.range.contains(&at));
        assert!((2..2 + a.len() + b.len()).all(covered), "{t}: {hits:?}");
        let once = mask_text(&t);
        assert_eq!(once, format!("x {SECRET_MARK} y"), "{t}");
        assert_eq!(mask_text(&once), once);
    }
}

/// Повторное ревью 9A: цепочка слипшихся ключей не квадратична — 1 МБ из `AKIA<16>` подряд
/// (≈ 52 000 ключей) сканируется быстро (замер — в журнале этапа).
#[test]
fn glued_chain_1mb_linear() {
    let key = format!("{}{}{}", "AK", "IA", "ABCDEFGH23456789");
    let t = key.repeat(1_048_576 / key.len());
    let t0 = std::time::Instant::now();
    let hits = scan_secrets(&t);
    let ms = t0.elapsed().as_millis();
    eprintln!("1 МБ AKIA-цепочки: {} находок за {ms} мс", hits.len());
    assert_eq!(hits.len(), t.len() / key.len());
    assert!(ms < 5000, "{ms} мс");
}

/// Ревью задачи 15b M6, I1: значение в обратных кавычках после ключа маскируется (кавычки
/// остаются); обычный inline code без ключа — нет.
#[test]
fn backtick_value_masked() {
    let pw = format!("hunter2{}", "hunter2");
    let cases = [
        (
            format!("password=`{pw}`"),
            format!("password=`{SECRET_MARK}`"),
        ),
        (
            format!("password: `{pw}`"),
            format!("password: `{SECRET_MARK}`"),
        ),
        (
            format!("DB_PASSWORD=`Sup3r{}`", "S3cret!"),
            format!("DB_PASSWORD=`{SECRET_MARK}`"),
        ),
        (
            format!("token = `abcdef{}`", "123456"),
            format!("token = `{SECRET_MARK}`"),
        ),
        // пароль-фраза с пробелами — до закрывающей кавычки
        (
            "secret: `two words here` и дальше".to_string(),
            format!("secret: `{SECRET_MARK}` и дальше"),
        ),
    ];
    for (t, want) in &cases {
        assert_eq!(one(t), SecretKind::KeyValue, "{t}");
        assert_eq!(&mask_text(t), want, "{t}");
        assert_eq!(mask_text(want), *want, "идемпотентно: {t}");
    }
    for t in [
        "запустите `cargo build` и `cargo test --release`",
        "`password` — имя поля, а не значение",
        "password=`${DB_PASSWORD}`",
        "token: `<your-token>`",
        "password=`short`",
    ] {
        assert!(scan_secrets(t).is_empty(), "{t}: {:?}", scan_secrets(t));
    }
}

/// Задача 3 M7.1 (`i:01M7Z9C3FAE8ARBCX00WSZJ6SD`): русские слова-ключи и их падежные формы, после
/// которых естественно стоит значение; значение маскируется и тогда, когда оно только из hex.
/// Слово «ключ» само по себе, другие формы слова, проза после двоеточия, идентификаторы и хэши без
/// слова-ключа — не секреты.
#[test]
fn ru_key_value_masked_and_guards() {
    let h64 = hex(64, 1);
    let h40 = hex(40, 2);
    let pw = format!("Qw{}", "erty12345");
    let v = format!("s3cr3t{}", "-value");
    let cases = [
        (format!("токен: {h64}"), format!("токен: {SECRET_MARK}")),
        (format!("Токен = {h40}"), format!("Токен = {SECRET_MARK}")),
        (format!("ТОКЕН:{h64}"), format!("ТОКЕН:{SECRET_MARK}")),
        (format!("пароль: {pw}"), format!("пароль: {SECRET_MARK}")),
        (
            format!("Пароль: \"{pw} {pw}\""),
            format!("Пароль: \"{SECRET_MARK}\""),
        ),
        (format!("секрет: {v}"), format!("секрет: {SECRET_MARK}")),
        (format!("ключ API: {v}"), format!("ключ API: {SECRET_MARK}")),
        (
            format!("Ключ api = {v}"),
            format!("Ключ api = {SECRET_MARK}"),
        ),
        (format!("api-ключ: {v}"), format!("api-ключ: {SECRET_MARK}")),
        (
            format!("API-токен: {h64}"),
            format!("API-токен: {SECRET_MARK}"),
        ),
        // падежные формы: «значение токена: …», «пароля: …», «секрета: …», «токеном `…`»
        (
            format!("значение токена: {h64}"),
            format!("значение токена: {SECRET_MARK}"),
        ),
        (format!("Пароля: {pw}"), format!("Пароля: {SECRET_MARK}")),
        (format!("секрета: {v}"), format!("секрета: {SECRET_MARK}")),
        (
            format!("войти с паролем `{pw}`"),
            format!("войти с паролем `{SECRET_MARK}`"),
        ),
        (
            format!("подписан токеном \"{h64}\""),
            format!("подписан токеном \"{SECRET_MARK}\""),
        ),
        (format!("паролем: {pw}"), format!("паролем: {SECRET_MARK}")),
        // ревью задачи 3: после именительного латинское слово — значение («пароль: admin» —
        // настоящий пароль), смешанный регистр — тоже; неразрывный пробел — тоже пробел
        (
            "пароль: admin".to_string(),
            format!("пароль: {SECRET_MARK}"),
        ),
        (
            format!("токен: abcdef{}", "12"),
            format!("токен: {SECRET_MARK}"),
        ),
        (
            "пароль: ПарольДляВхода".to_string(),
            format!("пароль: {SECRET_MARK}"),
        ),
        (
            format!("пароль:\u{a0}{pw}"),
            format!("пароль:\u{a0}{SECRET_MARK}"),
        ),
        (
            format!("ключ\u{a0}API\u{202f}=\u{a0}{v}"),
            format!("ключ\u{a0}API\u{202f}=\u{a0}{SECRET_MARK}"),
        ),
        // ревью круга 1, п. 3: проза после косвенной формы не прячет следующий ключ
        (
            format!("Тип токена: пароль: {pw}"),
            format!("Тип токена: пароль: {SECRET_MARK}"),
        ),
    ];
    // ревью кругов 1–4: после косвенной формы слово из букв и цифр — значение, если это не имя
    // алгоритма или кодировки из белого списка (целым словом); число — значение, если его единица
    // не из закрытого списка. Значения-пароли — склейкой из частей (правило проекта)
    for (form, value) in [
        ("пароля", ["pass", "w0rd"].concat()),
        ("пароля", ["p4", "ssword"].concat()),
        ("паролем", ["s3", "cret"].concat()),
        ("пароля", ["letme", "1n"].concat()),
        ("токена", ["hunter", "2x"].concat()),
        ("пароля", ["admin", "1pass"].concat()),
        ("api-ключ", ["sk1", "testx"].concat()),
        ("токена", ["kx7", "qpmzt"].concat()),
        ("пароля", ["123456", "Qwer"].concat()),
        // ревью круга 3, п. 1: «буквы + цифры + буквы» вне белого списка — значения
        ("пароля", ["oauth2", "pass"].concat()),
        ("токена", ["base64", "abc"].concat()),
        ("токена", ["hs256", "key"].concat()),
        ("пароля", ["pass2", "word"].concat()),
        ("пароля", ["admin2", "pass"].concat()),
        ("секрета", ["secret22", "ab"].concat()),
        ("пароля", ["hunter22", "pw"].concat()),
        ("паролем", ["mypass", "99xy"].concat()),
        ("пароля", ["md5", "hash"].concat()),
        ("токена", ["v2", "beta"].concat()),
        // п. 3: белый список — целым словом
        ("пароля", ["sha256", "secret"].concat()),
        ("пароля", ["Sha256", "Secret"].concat()),
        ("пароля", ["sha-256", "secret"].concat()),
        ("токена", ["utf8mb4", "x"].concat()),
        // п. 2: единица числа — из закрытого списка
        ("пароля", ["123456", "qwer"].concat()),
        ("пароля", ["1234", "pass"].concat()),
        ("пароля", ["2024", "love"].concat()),
        ("ключ API", ["12345", "abc"].concat()),
    ] {
        let t = format!("Значение {form}: {value}");
        let want = format!("Значение {form}: {SECRET_MARK}");
        assert_eq!(one(&t), SecretKind::KeyValue, "{t}");
        assert_eq!(mask_text(&t), want, "{t}");
        assert_eq!(mask_text(&want), want, "идемпотентно: {t}");
    }
    for (t, want) in &cases {
        assert_eq!(one(t), SecretKind::KeyValue, "{t}");
        assert_eq!(&mask_text(t), want, "{t}");
        assert_eq!(mask_text(want), *want, "идемпотентно: {t}");
    }
    let id = zam_core::Id::new().to_string();
    let sha1 = "9fceb02d0ae598e95dc970b74767f19372d61af8";
    let guards = [
        "ключ идемпотентности: abc123".to_string(),
        "ключ: abcdef123456".to_string(),
        "токенов: 1500".to_string(),
        "Токенов: 1500000".to_string(),
        "токен — это строка".to_string(),
        "токены: строки доступа".to_string(),
        format!("token_id: {id}"),
        format!("токен_id: {id}"),
        "/password/reset и /пароль/сброс".to_string(),
        format!("коммит {sha1}"),
        format!("sha256 {h64}"),
        format!("хэш {h64} и {}", h64.to_ascii_uppercase()),
        // «паролем» без кавычек и без разделителя — проза, а не значение
        "войти с паролем администратора".to_string(),
        "подписан токеном доступа".to_string(),
        // проза после двоеточия: одно слово кириллицей — не значение (знаки по краям не в счёт)
        "Пароль: хранится в Vault".to_string(),
        "Токен: устарел.".to_string(),
        "Токен: «одноразовый»".to_string(),
        // ревью задачи 3: после косвенных форм и «ключ API» — ещё латинское слово, число с
        // единицей из закрытого списка и имя алгоритма из белого списка (в том числе примеры из
        // репозитория)
        "Тип токена: Bearer".to_string(),
        // ревью круга 1, п. 2: после косвенной формы регистр слова не важен
        "Тип токена: OAuth, формат токена: JWT".to_string(),
        "Размер токена: 512КБ, срок секрета: 30дн".to_string(),
        "Хэш пароля: argon2id".to_string(),
        "Формат токена: base64url".to_string(),
        "Стоимость токена: 0,00002 $".to_string(),
        "`zam insight certify` обычным токеном: theorem — с доказательством".to_string(),
        "API-ключ: managed — случайный ключ этого запуска".to_string(),
        "Срок токена: 3600с, размер ключа API: 2048bit".to_string(),
        // значение — только на той же строке: «…токен:» в конце строки вводит блок ниже
        format!("В логе нашёлся токен:\n{pw}"),
        format!("пароль =\n\n`{pw}`"),
        // слово-ключ внутри другого слова
        "секретарь: Иванова".to_string(),
        format!("автотокен: {pw}"),
        // заглушки
        "пароль: <ваш-пароль>".to_string(),
        "токен: ${GITHUB_TOKEN}".to_string(),
    ];
    for t in &guards {
        assert!(scan_secrets(t).is_empty(), "{t}: {:?}", scan_secrets(t));
    }
    // ревью круга 2, п. 1: имена алгоритмов и кодировок после косвенных форм — проза, без учёта
    // регистра; по группе: хэши, хэширование паролей, кодировки, подписи JWT, ключи и протоколы
    for name in [
        "sha256",
        "SHA512",
        "sha3-256",
        "blake3",
        "blake2b",
        "argon2",
        "argon2i",
        "pbkdf2",
        "scrypt",
        "base64",
        "base58",
        "Base32",
        "utf8mb4",
        "utf16",
        "HS256",
        "RS512",
        "ES384",
        "ps256",
        "ed25519",
        "x25519",
        "secp256k1",
        "aes256",
        "rsa4096",
        "OAuth2",
        "EdDSA",
        "argon2id",
        "base64url",
        // ревью круга 3, п. 3: написания с дефисом, точкой, подчёркиванием
        "SHA-256",
        "UTF-8",
        "AES-256",
        "RSA-2048",
        "X.509",
        "P-256",
        "HMAC-SHA256",
        "PBKDF2-SHA256",
        "SHA3_512",
        // ревью круга 4, п. 3: новые группы — HMAC и утилиты, хэширование паролей, кодировки,
        // подписи, шифры, ключи и протоколы
        "HMAC-SHA1",
        "hmac-sha384",
        "sha256sum",
        "PBKDF2-HMAC-SHA256",
        "sha512crypt",
        "md5crypt",
        "cp1251",
        "KOI8-R",
        "UTF-16LE",
        "utf16be",
        "utf8_bin",
        "ES256K",
        "AES-256-GCM",
        "aes128gcm",
        "ChaCha20",
        "ChaCha20-Poly1305",
        "XChaCha20-Poly1305",
        "pkcs8",
        "PKCS12",
        "SAML2",
        "OAuth2.0",
    ] {
        for form in [
            "Хэш пароля",
            "Формат токена",
            "Алгоритм секрета",
            "ключ API",
        ] {
            let t = format!("{form}: {name}");
            assert!(scan_secrets(&t).is_empty(), "{t}: {:?}", scan_secrets(&t));
        }
    }
    // ревью кругов 2–3: число с единицей из закрытого списка — проза (значения от 5 символов, иначе
    // правило не совпадает вовсе): размеры в любом регистре, время, частота, экран
    for size in [
        "512KB",
        "512kB",
        "1024MB",
        "16384GB",
        "2048TB",
        "512KiB",
        "1024GiB",
        "512Мб",
        "512мБ",
        "4096Кб",
        "2048ТБ",
        "3600с",
        "2048bit",
        "1500ms",
        "120fps",
        "1920px",
        "10000rps",
        // ревью круга 4, п. 2
        "3600сек",
        "900sec",
        "1440m",
        "15mins",
        "90days",
        "100tps",
        "1000шт",
        "250µs",
    ] {
        let t = format!("Размер токена: {size}");
        assert!(scan_secrets(&t).is_empty(), "{t}: {:?}", scan_secrets(&t));
    }
}

/// Значение только из hex после английского слова-ключа маскируется (так было и до M7.1 —
/// сторож: исключение hex остаётся только у правила энтропии).
#[test]
fn en_key_value_hex_value_masked() {
    for (t, want) in [
        (
            format!("token: {}", hex(64, 3)),
            format!("token: {SECRET_MARK}"),
        ),
        (
            format!("api_key={}", hex(40, 4)),
            format!("api_key={SECRET_MARK}"),
        ),
        (
            format!("\"secret\": \"{}\"", hex(32, 5)),
            format!("\"secret\": \"{SECRET_MARK}\""),
        ),
    ] {
        assert_eq!(one(&t), SecretKind::KeyValue, "{t}");
        assert_eq!(mask_text(&t), want, "{t}");
    }
}

/// `Authorization: Digest …` (и `Proxy-Authorization:`): маскируется значение `response`, а
/// `username`, `nonce`, `cnonce`, `opaque` — не секреты; `response=` без схемы Digest — тоже.
#[test]
fn digest_authorization_masked() {
    let r = hex(32, 6);
    let cases = [
        (
            format!(
                r#"Authorization: Digest username="u", realm="r", nonce="n0nce1", uri="/", cnonce="c0nce2", response="{r}", opaque="o"#
            ),
            format!(
                r#"Authorization: Digest username="u", realm="r", nonce="n0nce1", uri="/", cnonce="c0nce2", response="{SECRET_MARK}", opaque="o"#
            ),
        ),
        (
            format!("Proxy-Authorization: digest username=u, response={r}, nc=00000001"),
            format!("Proxy-Authorization: digest username=u, response={SECRET_MARK}, nc=00000001"),
        ),
        // заголовок в JSON журнала: кавычки экранированы
        (
            format!(r#"{{"authorization": "Digest username=\"u\", response=\"{r}\""}}"#),
            format!(r#"{{"authorization": "Digest username=\"u\", response=\"{SECRET_MARK}\""}}"#),
        ),
    ];
    for (t, want) in &cases {
        assert_eq!(one(t), SecretKind::KeyValue, "{t}");
        assert_eq!(&mask_text(t), want, "{t}");
        assert_eq!(mask_text(want), *want, "идемпотентно: {t}");
    }
    for t in [
        format!(r#"HTTP response="{r}""#),
        r#"WWW-Authenticate: Digest realm="r", nonce="n0nce1abcdef", opaque="0paque1234""#
            .to_string(),
        "Authorization: Digest username=\"u\", response=\"<hex>\"".to_string(),
    ] {
        assert!(scan_secrets(&t).is_empty(), "{t}: {:?}", scan_secrets(&t));
    }
}

/// Правила флагов командной строки перенесены из клиента (`zam-cli` `snapshot::mask_flags`) в
/// `zam-secrets` без изменения поведения: ожидаемые строки — вывод прежней функции клиента на
/// `main` (задача 3 M7.1, проверено до переноса).
#[test]
fn mask_flags_moved() {
    let pw = ["Sx9", "kQ2", "vLm", "7Rt"].concat();
    let plain = ["Abc", "123", "Def", "456"].concat();
    let m = SECRET_MARK;
    let cases = [
        (
            format!("psql --password {pw} -h h"),
            format!("psql --password {m} -h h"),
        ),
        (
            format!("az login --client-secret={pw}"),
            format!("az login --client-secret={m}"),
        ),
        (
            format!("gpg --batch --passphrase \"{pw} {pw}\" -d f.gpg"),
            format!("gpg --batch --passphrase \"{m}\" -d f.gpg"),
        ),
        (
            format!("mysql -u root -p{pw} db"),
            format!("mysql -u root -p{m} db"),
        ),
        (
            format!("mysql -u root -p'{pw} {pw}' db"),
            format!("mysql -u root -p'{m}' db"),
        ),
        (
            format!("curl -u admin:{pw} https://h/x"),
            format!("curl -u admin:{m} https://h/x"),
        ),
        (
            format!("wget --user=admin:{pw} http://h"),
            format!("wget --user=admin:{m} http://h"),
        ),
        (
            format!("curl -H \"Authorization: Bearer {plain}\" https://h"),
            format!("curl -H \"Authorization: Bearer {m}\" https://h"),
        ),
        (
            format!("curl -H 'X-Api-Key: {plain}' https://h"),
            format!("curl -H 'X-Api-Key: {m}' https://h"),
        ),
        (
            format!(
                "curl -H \"Authorization: {}\" https://h",
                ["$2b$10$", "abcdefghijklmnop"].concat()
            ),
            format!("curl -H \"Authorization: {m}\" https://h"),
        ),
    ];
    for (t, want) in &cases {
        assert_eq!(&mask_flags(t), want, "{t}");
        assert_eq!(mask_flags(want), *want, "повторно: {t}");
    }
    for t in [
        "docker run -u 1000:1000 image",
        "curl -u 1000:1000 http://h",
        "cargo test -pzam-cli",
        "ssh -u admin:secretword host",
        "curl -H \"Authorization: Bearer $TOKEN\" https://h",
        "curl -H 'Authorization: Bearer ${API_TOKEN}' https://h",
        "curl -H \"Authorization: Basic %CREDS%\" https://h",
        "This is a basic implementation; bearer of bad news",
    ] {
        assert_eq!(mask_flags(t), t, "{t}");
    }
}

/// M9.1 T5, раунд исправлений 2 (решение контроллера M9.1): параметры PowerShell с одним
/// дефисом и секретным именем (`-Password`, `-Passwd`, `-Pwd`, `-Token`, `-AccessToken`,
/// `-ApiKey`, `-Secret`, `-ClientSecret`; без учёта регистра; значение словом, в кавычках, через
/// `:`) и `ConvertTo-SecureString <значение> -AsPlainText` маскируются, повторный вызов ничего не
/// меняет; обычные параметры (`-Path`, `-Force`), переменные, выражения, заглушки и правило `-p`
/// mysql — как прежде.
#[test]
fn mask_flags_powershell() {
    let pw = ["Sx9", "kQ2", "vLm", "7Rt"].concat();
    let m = SECRET_MARK;
    let cases = [
        (
            format!("New-LocalUser -Name u -Password {pw}"),
            format!("New-LocalUser -Name u -Password {m}"),
        ),
        (
            format!("Connect-X -password:{pw} -Force"),
            format!("Connect-X -password:{m} -Force"),
        ),
        (
            format!("Invoke-Api -ApiKey '{pw} {pw}' -Uri https://h"),
            format!("Invoke-Api -ApiKey '{m}' -Uri https://h"),
        ),
        (
            format!("Set-Secret -Token \"{pw}\" -Vault v"),
            format!("Set-Secret -Token \"{m}\" -Vault v"),
        ),
        (
            format!("Connect-G -AccessToken {pw} -ClientSecret: {pw} -Secret {pw} -PWD {pw}"),
            format!("Connect-G -AccessToken {m} -ClientSecret: {m} -Secret {m} -PWD {m}"),
        ),
        (
            format!("Login -Passwd {pw} -Path C:\\x"),
            format!("Login -Passwd {m} -Path C:\\x"),
        ),
        (
            format!("$s = ConvertTo-SecureString '{pw}' -AsPlainText -Force"),
            format!("$s = ConvertTo-SecureString '{m}' -AsPlainText -Force"),
        ),
        (
            format!("ConvertTo-SecureString -String {pw} -AsPlainText -Force"),
            format!("ConvertTo-SecureString -String {m} -AsPlainText -Force"),
        ),
    ];
    for (t, want) in &cases {
        assert_eq!(&mask_flags(t), want, "{t}");
        assert_eq!(mask_flags(want), *want, "повторно: {t}");
    }
    for t in [
        "Get-ChildItem -Path C:\\Users -Force",
        "Remove-Item -Path x -Recurse",
        "Set-Secret -Token $env:API_TOKEN",
        "Get-Credential -Password (Read-Host -AsSecureString)",
        "ConvertTo-SecureString $plain -AsPlainText -Force",
        "ConvertTo-SecureString abc",
        "Invoke-Api -ApiKey TOKEN",
        "cargo test -pzam-cli",
    ] {
        assert_eq!(mask_flags(t), t, "{t}");
    }
    assert_eq!(
        mask_flags(&format!("mysql -u root -p{pw} db")),
        format!("mysql -u root -p{m} db"),
        "правило -p mysql"
    );
}

/// Круг правок 1 задачи 5 M7.1 (решение координатора): правила флагов командной строки — часть
/// сканера, но **только внутри кода** Markdown: строки fenced-блоков (```` ``` ````/`~~~`, с
/// языком и без) и inline-спаны `` `…` ``. Маскируются `mysql -uroot -pS3cret` в блоке `sh`,
/// `curl -u admin:p4ss …` в inline-коде, `Authorization: Bearer <токен>` в блоке, перенос `\`;
/// сторожа — проза («используйте -u для пользователя», `mysql -p…` вне кода), `ls -la`,
/// `ssh -p 22`, `-p` без mysql и числовой `-u uid:gid` в коде. Вид — `command_flag`; повторная
/// маскировка ничего не меняет; клиентская [`mask_flags`] по прежнему тексту — без изменений.
#[test]
fn code_flags_masked_and_guards() {
    let pw = ["S3c", "ret", "9x"].concat();
    let tok = ["Abc", "123", "Def", "456"].concat();
    let m = SECRET_MARK;
    let cases = [
        (
            format!("Вход:\n\n```sh\nmysql -uroot -p{pw} db\n```\n"),
            format!("Вход:\n\n```sh\nmysql -uroot -p{m} db\n```\n"),
        ),
        (
            format!("Запрос: `curl -u admin:{pw} https://example.com/x` и всё."),
            format!("Запрос: `curl -u admin:{m} https://example.com/x` и всё."),
        ),
        (
            format!("```http\nGET /v1 HTTP/1.1\nAuthorization: Bearer {tok}\n```"),
            format!("```http\nGET /v1 HTTP/1.1\nAuthorization: Bearer {m}\n```"),
        ),
        (
            format!("~~~\npsql --password {pw} -h db\n~~~\n"),
            format!("~~~\npsql --password {m} -h db\n~~~\n"),
        ),
        (
            format!("```\nmysql \\\n  -uroot \\\n  -p{pw}\n```\n"),
            format!("```\nmysql \\\n  -uroot \\\n  -p{m}\n```\n"),
        ),
        (
            format!("- шаг\n  ```bash\n  curl -H 'X-Api-Key: {tok}' https://h\n  ```\n"),
            format!("- шаг\n  ```bash\n  curl -H 'X-Api-Key: {m}' https://h\n  ```\n"),
        ),
    ];
    for (t, want) in &cases {
        assert_eq!(&mask_text(t), want, "{t}");
        assert_eq!(mask_text(want), *want, "повторно: {t}");
        let hits = scan_flags_in_code(t);
        assert_eq!(hits.len(), 1, "{t}: {hits:?}");
        assert_eq!(hits[0].kind, SecretKind::CommandFlag);
        assert_eq!(hits[0].kind.as_str(), "command_flag");
        let want_value = if t.contains(&tok) {
            tok.as_str()
        } else {
            pw.as_str()
        };
        assert_eq!(&t[hits[0].range.clone()], want_value, "{t}");
    }
    // номер строки находки — строка значения
    assert_eq!(scan_flags_in_code(&cases[0].0)[0].line, 4);
    for t in [
        "Используйте -u для пользователя и -p для порта.".to_string(),
        format!("curl -u admin:{pw} https://h — в прозе не код"),
        "```sh\nls -la /tmp\n```".to_string(),
        "```\nssh -p 22 host\nscp -P 2222 f host:\n```".to_string(),
        "`grep -pfoo file`".to_string(),
        "```\ndocker run -u 1000:1000 image\ncurl -u 1000:1000 http://h\n```".to_string(),
        "`curl -H \"Authorization: Bearer $TOKEN\" https://h`".to_string(),
        "```\n# This is a basic implementation; bearer of bad news\n```".to_string(),
        // ворота — по своей строке: mysql в другой строке блока `-p` не открывает
        "```\nmysql --version\ncargo test -pzam-cli\n```".to_string(),
    ] {
        assert!(
            scan_flags_in_code(&t).is_empty(),
            "{t}: {:?}",
            scan_flags_in_code(&t)
        );
        assert_eq!(mask_text(&t), t, "{t}");
    }
    // текст команды снимка — прежняя функция клиента, без кода вокруг
    assert_eq!(
        mask_flags(&format!("mysql -uroot -p{pw} db")),
        format!("mysql -uroot -p{m} db")
    );
    assert_eq!(
        mask_text(&format!("mysql -uroot -p{pw} db")),
        format!("mysql -uroot -p{pw} db"),
        "в прозе (не в коде) сканер флаги не трогает"
    );
}

/// Круг правок 2 задачи 5 M7.1: код по CommonMark ([`zam_secrets::code`]) — забор в цитате,
/// многострочный инлайн-код (ворота — по спану целиком), одиночный `\r`; забор с отступом 4 — не
/// забор (а инлайн-код через строки — код), блок с отступом — не код. Значение не съедает
/// обратную кавычку и скобку без пары; заглушки из заглавных букв и `_` — не секрет; заголовок
/// `Authorization` в JSON и YAML.
#[test]
fn code_flags_round2_cases() {
    let pw = ["S3c", "ret", "9x"].concat();
    let tok = ["Abc", "123", "Def", "456"].concat();
    let m = SECRET_MARK;
    for (t, want) in [
        (
            format!("> ```sh\n> mysql -uroot -p{pw} db\n> ```\n"),
            format!("> ```sh\n> mysql -uroot -p{m} db\n> ```\n"),
        ),
        (
            format!("run `mysql -uroot\n-p{pw}` now"),
            format!("run `mysql -uroot\n-p{m}` now"),
        ),
        (
            format!("```\rmysql -p{pw}\r```\r"),
            format!("```\rmysql -p{m}\r```\r"),
        ),
        (
            format!("para\n    ```\nmysql -p{pw}\n    ```\nmysql -p{pw}"),
            format!("para\n    ```\nmysql -p{m}\n    ```\nmysql -p{pw}"),
        ),
        (
            format!("`` `mysql -p{pw}` ``"),
            format!("`` `mysql -p{m}` ``"),
        ),
        (
            format!("```sh\nX=$(mysql -uroot -p{pw})\necho `mysql -p{pw}`\n```"),
            format!("```sh\nX=$(mysql -uroot -p{m})\necho `mysql -p{m}`\n```"),
        ),
        (
            format!("```json\n{{\"Authorization\": \"Bearer {tok}\"}}\n```"),
            format!("```json\n{{\"Authorization\": \"Bearer {m}\"}}\n```"),
        ),
        (
            format!("```yaml\nheaders:\n  Authorization: \"Bearer {tok}\"\n```"),
            format!("```yaml\nheaders:\n  Authorization: \"Bearer {m}\"\n```"),
        ),
        (
            format!("```yaml\nauthorization: Bearer {tok}\n```"),
            format!("```yaml\nauthorization: Bearer {m}\n```"),
        ),
    ] {
        assert_eq!(mask_text(&t), want, "{t:?}");
        assert_eq!(mask_text(&want), want, "повторно: {t:?}");
    }
    for t in [
        format!("Text\n\n    mysql -uroot -p{pw} db\n\nmore"),
        "```\nmytool --token TOKEN --password PASSWORD\nmysql -pPASS_WORD\n```".to_string(),
        "```\nmytool --token <TOKEN> --password \"PASSWORD\"\n```".to_string(),
        format!("`mysql` then `-p{pw}`"),
        format!("`-p{pw}`"),
        format!("run `mysql -uroot\n\n-p{pw}` now"),
    ] {
        assert!(
            scan_flags_in_code(&t).is_empty(),
            "{t:?}: {:?}",
            scan_flags_in_code(&t)
        );
    }
    // клиентская функция — те же правила значения
    assert_eq!(
        mask_flags(&format!("X=$(mysql -uroot -p{pw}) && mytool --token TOKEN")),
        format!("X=$(mysql -uroot -p{m}) && mytool --token TOKEN")
    );
}

/// Враждебные входы правила флагов (круг правок 2 задачи 5 M7.1; прежние ворота были
/// квадратичны — 38 с на строке в 1 МБ, пробы ревьюера): одна строка `-px -px …`, цепочка
/// переносов `a -px \`, одна строка `-u a:b -u a:b …` в блоке кода — не больше 2 мс на 100 КБ и
/// 20 мс на 1 МБ (release). Те же входы с открытыми воротами (`mysql`/`curl` в строке: каждое
/// значение — настоящая находка, десятки тысяч масок на 100 КБ, цена — маскировка и повторный
/// скан вида) — линейно, не больше 4 бюджетов. `cargo test -p zam-secrets --release --test secrets
/// -- --ignored bench_scan_adversarial_flags --nocapture`.
#[test]
#[ignore]
fn bench_scan_adversarial_flags() {
    let build = |size: usize, head: &str, unit: &str| {
        let mut t = format!("```\n{head}");
        while t.len() < size {
            t.push_str(unit);
        }
        t.push_str("\n```\n");
        t
    };
    let mut rows = Vec::new();
    for size in [100 * 1024, 1024 * 1024] {
        for (name, head, unit, factor) in [
            ("строка -px", "", " -px", 1),
            ("цепочка \\", "", "a -px \\\n", 1),
            ("строка -u a:b", "", " -u a:b", 1),
            ("строка mysql -px", "mysql", " -px", 4),
            ("цепочка mysql \\", "mysql \\\n", "a -px \\\n", 4),
            ("строка curl -u a:b", "curl", " -u a:b", 4),
        ] {
            let t = build(size, head, unit);
            if factor > 1 {
                assert!(
                    mask_text(&t).contains(SECRET_MARK),
                    "{name}: маска не легла"
                );
            }
            let n = if size > 200 * 1024 { 3 } else { 10 };
            let t0 = std::time::Instant::now();
            for _ in 0..n {
                std::hint::black_box(scan_secrets(&t));
            }
            let per = t0.elapsed() / n;
            println!("scan_secrets ({name}, {} байт): {per:?}", t.len());
            let budget =
                std::time::Duration::from_micros((t.len() as u64 * 2000 * factor) / (100 * 1024));
            rows.push((name, t.len(), per, budget));
        }
    }
    for (name, len, per, budget) in rows {
        assert!(per <= budget, "{name} {len} байт: {per:?} > {budget:?}");
    }
}

/// Круг правок 3 задачи 5 M7.1: скобка у значения в кавычках — часть значения (`-p'X)'` →
/// `-p'‹secret›'`); заглушка из заглавных — не длиннее 24 знаков (длинная — похожа на ключ);
/// отвергнутое совпадение соседнее не прячет (`Authorization:"--password ""--password y`), и
/// повторная маска клиента ничего не меняет.
#[test]
fn flags_round3_cases() {
    let pw = ["S3c", "ret", "9x"].concat();
    let m = SECRET_MARK;
    assert_eq!(
        mask_flags(&format!("mysql -p'{pw})'")),
        format!("mysql -p'{m}'")
    );
    assert_eq!(
        mask_text(&format!("```\nmysql -p\"{pw})\" db\n```")),
        format!("```\nmysql -p\"{m}\" db\n```")
    );
    let caps = "XKQZJWPRMVNBTLHGFDSAYUEIOC";
    assert_eq!(
        mask_flags(&format!("mysql -p{caps}")),
        format!("mysql -p{m}"),
        "26 заглавных — не заглушка"
    );
    let max = "A".repeat(24);
    assert_eq!(
        mask_flags(&format!("mysql -p{max}")),
        format!("mysql -p{max}")
    );
    for t in [
        "Authorization:\"--password \"\"--password y",
        "Authorization:\"--password \"\"--token=f",
        "--token=X-Api-Key: ‹secret›X-Api-Key:\"zation",
    ] {
        let once = mask_flags(t);
        assert_eq!(mask_flags(&once), once, "{t:?}");
    }
    assert_eq!(
        mask_flags("Authorization:\"--password \"\"--password y"),
        format!("Authorization:\"{m} \"\"--password {m}")
    );
    let cmdlet = "ConvertTo-SecureString X-Api-Key: ConvertTo-SecureString  -AsPlainText";
    assert_eq!(mask_flags(cmdlet), cmdlet);
    assert_eq!(mask_flags(&mask_flags(cmdlet)), cmdlet);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2048))]
    /// Круг правок 3 задачи 5 M7.1: клиентская [`mask_flags`] идемпотентна — атомы флагов,
    /// кавычек, заголовков (и JSON-формы), скобок, заглушек, меток и ворот (атомы пробы
    /// ревьюера `t5r2probe idem`).
    #[test]
    fn mask_flags_idempotent(
        parts in proptest::collection::vec(
            prop_oneof![
                Just("```".to_string()),
                Just("`".to_string()),
                Just("\n".to_string()),
                Just("\r".to_string()),
                Just(" \\\n".to_string()),
                Just("    ".to_string()),
                Just("> ".to_string()),
                Just("- ".to_string()),
                Just("mysql ".to_string()),
                Just("curl ".to_string()),
                Just("-uroot ".to_string()),
                Just("-pS3cret9x".to_string()),
                Just("-p'a b'".to_string()),
                Just("-p\"a\nb\"".to_string()),
                Just("-p\"a)\"".to_string()),
                Just("-u admin:p4ss".to_string()),
                Just("--user=adm:p4ss ".to_string()),
                Just("--password \"x y\"".to_string()),
                Just("--password ".to_string()),
                Just("--token=abc123def".to_string()),
                Just("--token TOKEN".to_string()),
                Just("PASS_WORD".to_string()),
                Just("Authorization: Bearer abcdef123".to_string()),
                Just("{\"Authorization\": \"Bearer abcdef123\"}".to_string()),
                Just("Authorization: \"".to_string()),
                Just("Authorization:".to_string()),
                Just("\"Authorization\"".to_string()),
                Just(": ".to_string()),
                Just("Bearer ".to_string()),
                Just("X-Api-Key: ".to_string()),
                Just("x-api-key:".to_string()),
                Just("$TOKEN".to_string()),
                Just("-Password ".to_string()),
                Just("-token:".to_string()),
                Just("-ApiKey 'x y'".to_string()),
                Just("ConvertTo-SecureString ".to_string()),
                Just("-String ".to_string()),
                Just(" -AsPlainText".to_string()),
                Just(";".to_string()),
                Just("|".to_string()),
                Just("$(".to_string()),
                Just("(".to_string()),
                Just(")".to_string()),
                Just("))".to_string()),
                Just("<".to_string()),
                Just(">".to_string()),
                Just(SECRET_MARK.to_string()),
                Just("\u{2039}".to_string()),
                Just(" ".to_string()),
                Just("a".to_string()),
                Just("A".to_string()),
                Just("=".to_string()),
                Just("'".to_string()),
                Just("\"".to_string()),
                Just("ё".to_string()),
                "[A-Za-z0-9=/,:@\"' ()-]{1,10}",
            ],
            0..24,
        )
    ) {
        let text = parts.concat();
        let once = mask_flags(&text);
        prop_assert_eq!(mask_flags(&once), once, "{:?}", text);
    }
}

/// Скобки без пары после флага — линейно (круг правок 3 задачи 5 M7.1; прежняя обрезка
/// пересчитывала значение на каждую снятую скобку: 100 КБ — 18,7 с): `-p` + `)`, `--password )`,
/// `Authorization: )`, `curl -u a:)` на 100 КБ и 1 МБ в блоке кода и клиентская [`mask_flags`] —
/// не больше 2 мс на 100 КБ (release). `cargo test -p zam-secrets --release --test secrets --
/// --ignored bench_scan_paren_flags --nocapture`.
#[test]
#[ignore]
fn bench_scan_paren_flags() {
    let mut rows = Vec::new();
    for size in [100 * 1024, 1024 * 1024] {
        for (name, head) in [
            ("-p)))", "```\nmysql -p"),
            ("--password )))", "```\n --password "),
            ("Authorization: )))", "```\nAuthorization: "),
            ("curl -u a:)))", "```\ncurl -u a:"),
        ] {
            let mut t = head.to_string();
            t.push_str(&")".repeat(size));
            t.push_str("\n```\n");
            let n = if size > 200 * 1024 { 3 } else { 10 };
            let t0 = std::time::Instant::now();
            for _ in 0..n {
                std::hint::black_box(scan_secrets(&t));
            }
            let per = t0.elapsed() / n;
            println!("scan_secrets ({name}, {} байт): {per:?}", t.len());
            rows.push((name, t.len(), per));
        }
        let t = format!("mysql -p{}", ")".repeat(size));
        // первый вызов собирает регулярки ворот — не в замер
        std::hint::black_box(mask_flags("mysql -px"));
        let n = if size > 200 * 1024 { 3 } else { 10 };
        let t0 = std::time::Instant::now();
        for _ in 0..n {
            std::hint::black_box(mask_flags(&t));
        }
        let per = t0.elapsed() / n;
        println!("mask_flags (-p))), {} байт): {per:?}", t.len());
        rows.push(("mask_flags -p)))", t.len(), per));
    }
    for (name, len, per) in rows {
        let budget = std::time::Duration::from_micros((len as u64 * 2000) / (100 * 1024));
        assert!(per <= budget, "{name} {len} байт: {per:?} > {budget:?}");
    }
}

/// Много `ConvertTo-SecureString` — один линейный проход: не больше 2 мс на 100 КБ (release).
/// `cargo test -p zam-secrets --release --test secrets -- --ignored
/// bench_scan_secure_string_flags --nocapture`.
#[test]
#[ignore]
fn bench_scan_secure_string_flags() {
    for size in [100 * 1024, 1024 * 1024] {
        let unit = "ConvertTo-SecureString abc -AsPlainText\n";
        let body = unit.repeat(size / unit.len() + 1);
        let text = format!("```powershell\n{body}\n```");
        let n = if size > 200 * 1024 { 3 } else { 10 };
        let started = std::time::Instant::now();
        for _ in 0..n {
            std::hint::black_box(scan_secrets(&text));
        }
        let per = started.elapsed() / n;
        let budget = std::time::Duration::from_micros((text.len() as u64 * 2000) / (100 * 1024));
        println!("scan_secrets (SecureString, {} байт): {per:?}", text.len());
        assert!(per <= budget, "{} байт: {per:?} > {budget:?}", text.len());
    }
}

/// Круг правок 3–4 задачи 5 M7.1, сквозь [`mask_text`]: флаги в блоках пунктов списка — забор с
/// отступом от колонки пункта (оба примера координатора, вложенный список) и забор на
/// абсолютном отступе до 3, код которого левее пункта (шесть примеров ревьюера); закрывающий
/// забор левее пункта закрывает блок.
#[test]
fn code_flags_in_list_items() {
    let pw = ["S3c", "ret", "9x"].concat();
    for t in [
        format!(
            "1. Шаг:\n\n    ```sh\n    mysql -uroot -p{pw}\n\n    mysql -p{pw} other\n    ```\n"
        ),
        format!(
            "- Деплой:\n\n    ```bash\n    export A=1\n\n    curl -u admin:{pw} https://h\n    ```\n"
        ),
        format!("- a\n  - b\n\n      ```sh\n      mysql -p{pw}\n      ```\n"),
        format!("- Подключение:\n  ```\nmysql -uroot -p{pw}\n  ```\n"),
        format!("1. Run:\n   ```sh\n  mysql -uroot -p{pw}\n   ```"),
        format!("1. Run:\n   ```sh\nmysql -uroot -p{pw}\n   ```"),
        format!("- Шаг:\n  ```sh\n  cd /x\nmysql -uroot -p{pw}\n  ```"),
        format!("- a\n> цитата\n  ```\nmysql -p{pw}\n  ```"),
        format!("- a\n>   ```\n> mysql -p{pw}\n> ```"),
        format!("- ```sh\nmysql -p{pw}\n```"),
    ] {
        let m = mask_text(&t);
        assert!(!m.contains(&pw) && m.contains(SECRET_MARK), "{t:?} → {m:?}");
        assert_eq!(mask_text(&m), m, "повторно: {t:?}");
    }
    // забор левее пункта — по CommonMark конец пункта и новый блок: второй секрет тоже в коде
    // (круг правок 5, N2; в круге 4 тест закреплял обратное)
    let t = format!("- a\n  ```\n  mysql -p{pw}\n```\nmysql -p{pw}\n");
    assert_eq!(
        mask_text(&t),
        format!("- a\n  ```\n  mysql -p{SECRET_MARK}\n```\nmysql -p{SECRET_MARK}\n")
    );
}

/// Уточнение в скобках между ключом и разделителем (круг правок 3 задачи 6 M7.1): значение
/// маскируется и у английских, и у русских ключей; скобка без разделителя после неё («токен
/// (см. выше) — это строка») — не ключ-значение; скобка длиннее 40 знаков — тоже.
#[test]
fn key_value_with_qualifier() {
    let pw = ["hunter", "7Qz9x"].concat();
    let m = SECRET_MARK;
    for (t, want) in [
        (format!("token (prod): {pw}"), format!("token (prod): {m}")),
        (
            format!("password (стенд) = {pw}"),
            format!("password (стенд) = {m}"),
        ),
        (format!("API_KEY (CI)={pw}"), format!("API_KEY (CI)={m}")),
        (
            format!("пароль (стенд) = {pw}"),
            format!("пароль (стенд) = {m}"),
        ),
        (format!("Токен (prod): {pw}"), format!("Токен (prod): {m}")),
        (
            format!("**token** (dev): {pw}"),
            format!("**token** (dev): {m}"),
        ),
        // круг правок 5, M-d: значение на следующей строке — как у ветки без уточнения
        (
            format!("password (стенд):\n  {pw}"),
            format!("password (стенд):\n  {m}"),
        ),
    ] {
        assert_eq!(mask_text(&t), want, "{t}");
        assert_eq!(mask_text(&want), want, "повторно: {t}");
    }
    for t in [
        "токен (см. выше) — это строка".to_string(),
        "token (see above) is a string".to_string(),
        format!("token ({}): {pw}", "x".repeat(41)),
        "пароль (стенд)".to_string(),
        // круг правок 4, M1: вызов и объявление функции — не ключ с уточнением (перед скобкой
        // нет пробела)
        "```python\n@property\ndef token(self):\n    return self._token\n```".to_string(),
        "```python\ndef password(self):\n    return self._password\n```".to_string(),
        "```ts\nasync function getToken(req: Request): Promise<string> {\n```".to_string(),
        "```kotlin\nfun refreshToken(ctx: Context): Boolean = true\n```".to_string(),
        "secret(n) = fibonacci(n)".to_string(),
    ] {
        assert_eq!(mask_text(&t), t, "{t}");
    }
}

/// Метки `‹secret-N›` (круг правок 3) и `‹secret-T-N›` (вид для записи агентом, круг правок 5
/// задачи 6 M7.1) — уже замаскированное место: `mask_text` их не трогает ни как значение ключа,
/// ни как пароль в URL, ни как значение флага в коде.
#[test]
fn numbered_mark_is_placeholder() {
    for t in [
        "password = ‹secret-3›",
        "token: \"‹secret-1›\"",
        "база: https://user:‹secret-12›@db.example.com/",
        "```sh\nmysql -uroot -p‹secret-2› db\n```",
        "```sh\ncurl -H \"Authorization: Bearer ‹secret-4›\" https://h\n```",
        "пароль: ‹secret-5›",
        "‹secret-1›‹secret-2›",
        "password = ‹secret-0a1b2c-3›",
        "база: https://user:‹secret-ffffff-12›@db.example.com/",
        "```sh\nmysql -uroot -p‹secret-123456-2› db\n```",
    ] {
        assert_eq!(mask_text(t), t, "{t}");
        assert!(scan_secrets(t).is_empty(), "{t}");
    }
    assert_eq!(
        zam_secrets::mark_at("‹secret-12›x"),
        Some(("‹secret-12›".len(), Mark::Numbered(12)))
    );
    assert_eq!(
        zam_secrets::mark_at("‹secret-0a1b2c-7›x"),
        Some(("‹secret-0a1b2c-7›".len(), Mark::Tagged("0a1b2c", 7)))
    );
    assert_eq!(
        zam_secrets::mark_at(&format!("{SECRET_MARK}x")),
        Some((SECRET_MARK.len(), Mark::Plain))
    );
    for t in [
        "‹secret-›",
        "‹secret-1",
        "‹secret-1234567890›",
        "‹secret-a›",
        "‹secret-0A1B2C-7›",
        "‹secret-0a1b2-7›",
        "‹secret-0a1b2c-›",
    ] {
        assert_eq!(zam_secrets::mark_at(t), None, "{t}");
    }
}
