//! `planos update`: installs the latest release when it is newer than this binary, by running
//! the project's install.sh into the folder this binary is in (so the Claude Code plugin and
//! the agy hooks are refreshed the same way a first install does it).

use std::path::PathBuf;
use std::process::Command;

const REPO: &str = "https://github.com/feryadialoi/planos";

pub const USAGE: &str = "\
Usage: planos update [--check] [--force]

Installs the latest PlanOS release when it is newer than this one, with install.sh, into the
folder this planos is in. The Claude Code plugin and the agy hooks are refreshed with it, and
the running PlanOS service restarts on the new version.

  --check   Only say whether a newer release exists (exit code 0 when up to date, 1 when not)
  --force   Install the latest release even when this one is not older";

pub fn cli(args: &[String], current: &str) -> i32 {
    let mut check = false;
    let mut force = false;
    for a in args {
        match a.as_str() {
            "--check" => check = true,
            "--force" => force = true,
            "-h" | "--help" => {
                println!("{USAGE}");
                return 0;
            }
            other => {
                eprintln!("planos update: unknown option {other}\n\n{USAGE}");
                return 2;
            }
        }
    }
    let latest = match latest_tag() {
        Ok(tag) => tag,
        Err(e) => {
            eprintln!("planos update: {e}");
            return 1;
        }
    };
    let latest_version = latest.trim_start_matches('v');
    let newer = is_newer(latest_version, current);
    if check {
        if newer {
            println!("PlanOS {latest_version} is out (this is {current}): run planos update");
            return 1;
        }
        println!("PlanOS {current} is the latest");
        return 0;
    }
    if !newer && !force {
        println!("PlanOS {current} is the latest");
        return 0;
    }
    let dir = match std::env::current_exe()
        .ok()
        .and_then(|p| p.canonicalize().ok())
        .and_then(|p| p.parent().map(PathBuf::from))
    {
        Some(d) => d,
        None => {
            eprintln!("planos update: can't tell where this planos is installed");
            return 1;
        }
    };
    // A build from a checkout would be replaced by a release; that is not an update.
    if dir.ends_with("target/debug") || dir.ends_with("target/release") {
        eprintln!(
            "planos update: this planos is a build in {}; install a release with install.sh",
            dir.display()
        );
        return 1;
    }
    // A release is published once Linux is built and its Mac binaries follow a few minutes later:
    // wait for this machine's binary rather than compile one.
    if let Some(t) = target()
        && !asset_exists(&latest, t)
    {
        println!(
            "PlanOS {latest_version} is out, but its {t} binary is still being built: run planos update again in a few minutes"
        );
        return 0;
    }
    println!(
        "Updating PlanOS {current} -> {latest_version} in {}",
        dir.display()
    );
    let script = format!("curl -fsSL {REPO}/raw/main/install.sh | sh -s -- --dir \"$PLANOS_DIR\"");
    match Command::new("sh")
        .arg("-c")
        .arg(&script)
        .env("PLANOS_DIR", &dir)
        .status()
    {
        Ok(s) if s.success() => 0,
        Ok(s) => {
            eprintln!("planos update: install.sh failed ({s})");
            1
        }
        Err(e) => {
            eprintln!("planos update: can't run sh: {e}");
            1
        }
    }
}

/// The newest release's tag, from where GitHub's /releases/latest redirects to (no API, so
/// no rate limit).
fn latest_tag() -> Result<String, String> {
    let out = Command::new("curl")
        .args([
            "-fsSLI",
            "-o",
            "/dev/null",
            "-w",
            "%{url_effective}",
            &format!("{REPO}/releases/latest"),
        ])
        .output()
        .map_err(|e| format!("can't run curl: {e}"))?;
    if !out.status.success() {
        return Err("can't reach GitHub for the latest release".into());
    }
    tag_of(&String::from_utf8_lossy(&out.stdout))
        .ok_or_else(|| "GitHub did not say which release is the latest".into())
}

/// The release target of this machine, as install.sh names it; None where no binary is built.
fn target() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => Some("aarch64-apple-darwin"),
        ("macos", "x86_64") => Some("x86_64-apple-darwin"),
        ("linux", "x86_64") => Some("x86_64-unknown-linux-musl"),
        ("linux", "aarch64") => Some("aarch64-unknown-linux-musl"),
        _ => None,
    }
}

/// Whether release `tag` has the binary for `target` yet. A failed check counts as yes, so
/// install.sh still says what went wrong.
fn asset_exists(tag: &str, target: &str) -> bool {
    let url = format!("{REPO}/releases/download/{tag}/planos-{target}.tar.gz");
    match Command::new("curl")
        .args(["-sSLI", "-o", "/dev/null", "-w", "%{http_code}", &url])
        .output()
    {
        Ok(out) => String::from_utf8_lossy(&out.stdout).trim() != "404",
        Err(_) => true,
    }
}

/// The tag at the end of a .../releases/tag/<tag> URL.
fn tag_of(url: &str) -> Option<String> {
    let tag = url.trim().rsplit_once("/releases/tag/")?.1;
    (!tag.is_empty()).then(|| tag.to_string())
}

/// Whether version `a` (1.2.3) is newer than `b`. A `b` that is not a version (a local build
/// says "dev") counts as older.
fn is_newer(a: &str, b: &str) -> bool {
    let parse = |v: &str| -> Option<Vec<u64>> { v.split('.').map(|p| p.parse().ok()).collect() };
    match (parse(a), parse(b)) {
        (Some(a), Some(b)) => a > b,
        (Some(_), None) => true,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_by_number() {
        assert!(is_newer("0.4.10", "0.4.9"));
        assert!(is_newer("0.5.0", "0.4.12"));
        assert!(!is_newer("0.4.5", "0.4.5"));
        assert!(!is_newer("0.4.4", "0.4.5"));
        assert!(is_newer("0.4.5", "dev"));
    }

    #[test]
    fn the_tag_comes_from_the_redirect() {
        assert_eq!(
            tag_of("https://github.com/feryadialoi/planos/releases/tag/v0.4.5\n").as_deref(),
            Some("v0.4.5")
        );
        assert_eq!(
            tag_of("https://github.com/feryadialoi/planos/releases"),
            None
        );
    }
}
