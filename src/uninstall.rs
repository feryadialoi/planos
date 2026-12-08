//! `planos uninstall`: removes what install.sh set up. It stops the service, takes PlanOS's hooks
//! out of agy, removes the Claude Code plugin and its marketplace, and deletes this binary. The
//! saved plans in ~/.planos stay unless --delete-data is given.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const PLUGIN: &str = "planos@planos";
const MARKETPLACE: &str = "planos";

pub const USAGE: &str = "\
Usage: planos uninstall [--delete-data] [--dry-run]

Stops the PlanOS service, removes PlanOS's hooks from agy, removes the Claude Code plugin
planos@planos and its marketplace, and deletes this planos binary. Saved plans in ~/.planos stay.

  --delete-data   Also delete ~/.planos (saved plans, comments and settings)
  --dry-run       Only list what would be removed";

pub fn cli(args: &[String]) -> i32 {
    let mut delete_data = false;
    let mut dry_run = false;
    for a in args {
        match a.as_str() {
            "--delete-data" => delete_data = true,
            "--dry-run" => dry_run = true,
            "-h" | "--help" => {
                println!("{USAGE}");
                return 0;
            }
            other => {
                eprintln!("planos uninstall: unknown option {other}\n\n{USAGE}");
                return 2;
            }
        }
    }
    let mut failed = false;
    // The service first, so nothing holds ~/.planos or runs the binary while it goes.
    let running = crate::client::Client::new()
        .ok()
        .and_then(|c| c.version())
        .is_some();
    if running {
        if dry_run {
            println!("would stop the running PlanOS service");
        } else if let Err(e) = crate::stop() {
            failed = true;
            eprintln!("planos uninstall: {e:#}");
        }
    }

    let mut did = |what: String, result: Result<(), String>| match result {
        Ok(()) => println!(
            "{}{what}",
            if dry_run { "would remove " } else { "removed " }
        ),
        Err(e) => {
            failed = true;
            eprintln!("planos uninstall: could not remove {what}: {e}");
        }
    };

    if let Ok(path) = crate::agy::hooks_file()
        && crate::agy::has_hooks(&path)
    {
        let r = if dry_run {
            Ok(())
        } else {
            crate::agy::setup(&path, true)
                .map(|_| ())
                .map_err(|e| format!("{e:#}"))
        };
        did(format!("the agy hooks from {}", path.display()), r);
    }

    if has_claude() {
        if listed(&["plugin", "list"], PLUGIN) {
            did(
                format!("the Claude Code plugin {PLUGIN}"),
                claude(&["plugin", "uninstall", PLUGIN], dry_run),
            );
        }
        if listed(&["plugin", "marketplace", "list"], MARKETPLACE) {
            did(
                format!("the Claude Code marketplace {MARKETPLACE}"),
                claude(&["plugin", "marketplace", "remove", MARKETPLACE], dry_run),
            );
        }
    }

    match installed_binary() {
        Some(bin) => {
            let r = if dry_run {
                Ok(())
            } else {
                std::fs::remove_file(&bin).map_err(|e| e.to_string())
            };
            did(bin.display().to_string(), r);
        }
        None => println!("kept this planos: it is a build in a checkout, not an installed release"),
    }
    if let Some(home) = std::env::var_os("HOME")
        && Path::new(&home).join(".cargo/bin/planos").exists()
    {
        println!(
            "note: an older planos is in ~/.cargo/bin; remove it with: cargo uninstall planos"
        );
    }

    let data = crate::client::home();
    if delete_data {
        if data.exists() {
            let r = if dry_run {
                Ok(())
            } else {
                std::fs::remove_dir_all(&data).map_err(|e| e.to_string())
            };
            did(format!("{} (saved plans and settings)", data.display()), r);
        }
    } else if data.exists() {
        println!(
            "kept {} (saved plans); delete it with: planos uninstall --delete-data",
            data.display()
        );
    }
    if failed { 1 } else { 0 }
}

/// The binary this is, unless it is a cargo build inside a checkout.
fn installed_binary() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    let dir = exe.parent()?;
    if dir.ends_with("target/debug") || dir.ends_with("target/release") {
        return None;
    }
    Some(exe)
}

fn has_claude() -> bool {
    Command::new("claude")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Whether `claude <args>` lists an entry named exactly `name`.
fn listed(args: &[&str], name: &str) -> bool {
    let Ok(out) = Command::new("claude")
        .args(args)
        .stderr(Stdio::null())
        .output()
    else {
        return false;
    };
    lists(&String::from_utf8_lossy(&out.stdout), name)
}

/// Entries print as "❯ name" on their own line.
fn lists(text: &str, name: &str) -> bool {
    text.lines()
        .any(|l| l.trim().trim_start_matches('❯').trim() == name)
}

fn claude(args: &[&str], dry_run: bool) -> Result<(), String> {
    if dry_run {
        return Ok(());
    }
    let out = Command::new("claude")
        .args(args)
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_match_by_exact_name() {
        let list =
            "Installed plugins:\n\n  ❯ planos@planos\n    Version: 0.3.1\n  ❯ specos@specos\n";
        assert!(lists(list, "planos@planos"));
        assert!(!lists(list, "planos"));
        assert!(lists("  ❯ planos\n    Source: Folder (/x)\n", "planos"));
        assert!(!lists("  ❯ planos-extra\n", "planos"));
    }
}
