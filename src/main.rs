mod agy;
mod client;
mod daemon;
mod hook;
mod render;
mod store;
mod uninstall;
mod update;

use std::io::Read;
use std::process::ExitCode;

use anyhow::{Context, Result};

/// The release version, set by the release build; a local build says the crate's.
pub const VERSION: &str = match option_env!("PLANOS_VERSION") {
    Some(v) => v,
    None => env!("CARGO_PKG_VERSION"),
};

const USAGE: &str = "PlanOS: plan with Claude Code or agy in the browser.

Usage:
  planos hook [--agent agy]    Run as a hook (reads the hook JSON on stdin)
  planos open                  Open the PlanOS page
  planos setup agy [--remove]  Add PlanOS's hooks to agy (or remove them)
  planos update [--check]      Install the latest release when it is newer
  planos uninstall [--delete-data] [--dry-run]
                               Remove the plugin, the agy hooks and this binary (keeps ~/.planos)
  planos serve                 Run the local service (started for you by the hooks)
  planos status                Show whether the service is running
  planos stop                  Stop the service
  planos --version

Environment:
  PLANOS_HOME=dir       State directory (default ~/.planos)
  PLANOS_PORT=n         Service port (default 47820)
  PLANOS_NO_BROWSER=1   Print the page URL instead of opening a browser, and never move focus
  PLANOS_URL_FILE=path  Also write the page URL to this file

~/.planos/config.json can set the browser:
  {\"browser\": [\"/Applications/Google Chrome.app/Contents/MacOS/Google Chrome\", \"--profile-directory=Default\"]}
and turn off moving between the terminal and the page:
  {\"focus\": false}";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("hook") => run_hook(&args[1..]),
        Some("setup") => setup(&args[1..]),
        Some("update") => return ExitCode::from(update::cli(&args[1..], VERSION) as u8),
        Some("uninstall") => return ExitCode::from(uninstall::cli(&args[1..]) as u8),
        Some("serve") => serve(),
        Some("open") => open(),
        Some("status") => status(),
        Some("stop") => stop(),
        Some("--version" | "-V") => {
            println!("planos {VERSION}");
            Ok(())
        }
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        // For hooks, exit 1 is a non-blocking error: Claude Code carries on
        // with its own dialog, so a PlanOS failure never strands a session.
        Err(e) => {
            eprintln!("PlanOS: {e:#}");
            ExitCode::from(1)
        }
    }
}

fn run_hook(args: &[String]) -> Result<()> {
    let agent = match args {
        [] => None,
        [flag, a] if flag == "--agent" && a == "agy" => Some("agy"),
        _ => anyhow::bail!("unknown hook arguments: {} (expected --agent agy)", args.join(" ")),
    };
    let mut stdin = String::new();
    std::io::stdin().read_to_string(&mut stdin).context("read hook input")?;
    let input: serde_json::Value = serde_json::from_str(&stdin).context("parse hook input")?;
    if agent == Some("agy") {
        println!("{}", agy::run_hook(&input)?);
    } else if let Some(out) = client::run_hook(&input)? {
        println!("{out}");
    }
    Ok(())
}

fn setup(args: &[String]) -> Result<()> {
    let remove = match args {
        [a] if a == "agy" => false,
        [a, r] if a == "agy" && r == "--remove" => true,
        _ => anyhow::bail!("usage: planos setup agy [--remove]"),
    };
    let path = agy::hooks_file()?;
    let changed = agy::setup(&path, remove)?;
    let what = match (remove, changed) {
        (false, true) => "added the planos hooks to",
        (false, false) => "the planos hooks are already in",
        (true, true) => "removed the planos hooks from",
        (true, false) => "no planos hooks in",
    };
    println!("PlanOS: {what} {}", path.display());
    if !remove {
        println!("Start agy in plan mode (agy --mode plan, or shift+tab) and ask for a plan.");
    }
    Ok(())
}

fn serve() -> Result<()> {
    let home = client::home();
    let token = client::token(&home)?;
    let rt = tokio::runtime::Runtime::new().context("start runtime")?;
    rt.block_on(daemon::serve(home, client::port(), token))
}

fn open() -> Result<()> {
    let c = client::Client::new()?;
    c.ensure()?;
    c.open_browser(&c.url("/"));
    Ok(())
}

fn status() -> Result<()> {
    let c = client::Client::new()?;
    match c.version() {
        Some(v) => println!("PlanOS service {v} running at {}", c.base),
        None => println!("PlanOS service is not running"),
    }
    Ok(())
}

pub fn stop() -> Result<()> {
    let c = client::Client::new()?;
    if c.version().is_none() {
        println!("PlanOS service is not running");
        return Ok(());
    }
    let res = ureq::post(&format!("{}/api/shutdown", c.base)).set(daemon::TOKEN_HEADER, &c.token).call();
    match res {
        Ok(_) => println!("PlanOS service stopped"),
        Err(e) => anyhow::bail!("could not stop the service: {e}"),
    }
    Ok(())
}
