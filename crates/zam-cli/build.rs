//! Git-хэш для `zam --version`: `ZAM_GIT_SHA` из окружения, иначе `git rev-parse --short=12 HEAD`,
//! иначе `unknown`; значение берётся, только если оно из `[0-9a-f]` (после `trim`, в нижнем
//! регистре; первые 12 символов) — иначе как нет его ([`git_sha`], M8.10 T2).
//!
//! Стек главного потока `zam` на Windows (MSVC) — 8 МБ, как у главного потока Linux (M6.5,
//! задача 6): clap derive строит дерево команд целиком при любом вызове (`zam --version` тоже),
//! а в отладочной сборке кадры `augment_subcommands` не переиспользуют слоты временных `Arg`.
//! С `zam idea review` разбор аргументов потребовал ≈ 1,08 МБ при 1 МБ по умолчанию у
//! компоновщика MSVC — `STATUS_STACK_OVERFLOW` до первой строки `main`. Размер — резерв
//! адресного пространства, память выделяется по мере роста стека: холодный старт не меняется.
use std::path::Path;
use std::process::Command;

/// Резерв стека главного потока `zam` на Windows, байт.
const WINDOWS_MAIN_STACK: u32 = 8 * 1024 * 1024;

fn watch(p: &Path) {
    if p.exists() {
        println!("cargo:rerun-if-changed={}", p.display());
    }
}

/// Git-хэш для хвоста `--version` (M8.10 T2): строка после `trim` в нижнем регистре только из
/// `[0-9a-f]` — её первые 12 символов; иное (пусто, `local`, не hex) — `None`, как нет значения.
/// `zam_core::version::parse` принимает хвост только `(hex)` или `(unknown)`: иначе проба
/// `--version` при обновлении отвергла бы такую сборку как «не версия».
fn git_sha(s: &str) -> Option<String> {
    let s = s.trim().to_ascii_lowercase();
    (!s.is_empty() && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| s.chars().take(12).collect())
}

fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
        && std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc")
    {
        println!("cargo:rustc-link-arg-bin=zam=/STACK:{WINDOWS_MAIN_STACK}");
    }
    println!("cargo:rerun-if-env-changed=ZAM_GIT_SHA");
    let git = Path::new("../../.git");
    if git.is_dir() {
        let head = git.join("HEAD");
        watch(&head);
        if let Ok(text) = std::fs::read_to_string(&head)
            && let Some(r) = text.trim().strip_prefix("ref: ")
        {
            watch(&git.join(r));
        }
        watch(&git.join("packed-refs"));
    }
    let sha = std::env::var("ZAM_GIT_SHA")
        .ok()
        .and_then(|s| git_sha(&s))
        .or_else(|| {
            Command::new("git")
                .args(["rev-parse", "--short=12", "HEAD"])
                .output()
                .ok()
                .filter(|o| o.status.success())
                .and_then(|o| String::from_utf8(o.stdout).ok())
                .and_then(|s| git_sha(&s))
        })
        .unwrap_or_else(|| "unknown".into());
    println!("cargo:rustc-env=ZAM_GIT_SHA={sha}");
}
