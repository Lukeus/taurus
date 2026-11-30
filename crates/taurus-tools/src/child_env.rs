//! What a command the model runs does not inherit from this process.
//!
//! A provider key exported in the shell that started Taurus is in this
//! process's environment, and every child inherits the environment whole. So
//! `printenv`, or any program a standing grant covers that prints its
//! environment, would put the key in a tool result, which goes to the provider
//! and into the transcript. The key is Taurus's credential, not the project's,
//! and nothing the model is asked to do needs it.
//!
//! Held back from commands the model starts — `run_command` in both its piped
//! and terminal forms, background commands, and skill scripts:
//!
//! - every variable Taurus itself has read a key from (`api_key_env` for a
//!   provider, a search backend or a speech engine), as [`hold_back`] records,
//! - and any variable whose name ends in `_API_KEY`, which is how every
//!   provider spells its own.
//!
//! `TAURUS_PASS_ENV`, a comma-separated list of names, lets one through anyway:
//! a project whose tests call a provider with the person's own key.
//!
//! Not applied to what the person configured to start themselves — hooks, MCP
//! servers, language servers, the terminal tab — which commonly need a token
//! from the environment and are not the model's choice of program.

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::sync::{Mutex, OnceLock, PoisonError};

/// The variable that lets named ones through.
pub const PASS_ENV: &str = "TAURUS_PASS_ENV";

fn held() -> &'static Mutex<BTreeSet<String>> {
    static HELD: OnceLock<Mutex<BTreeSet<String>>> = OnceLock::new();
    HELD.get_or_init(|| Mutex::new(BTreeSet::new()))
}

/// Records that Taurus reads a credential from the variable `name`, so no
/// command the model runs inherits it.
pub fn hold_back(name: &str) {
    let name = name.trim();
    if name.is_empty() {
        return;
    }
    held()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(name.to_string());
}

/// Whether a variable called `name` is withheld, with `passed` the names
/// [`PASS_ENV`] lets through.
fn withheld(name: &str, recorded: &BTreeSet<String>, passed: &BTreeSet<String>) -> bool {
    if passed.contains(name) {
        return false;
    }
    // Compared as written on Unix; Windows variable names are not case
    // sensitive, so `Anthropic_Api_Key` is the same variable there.
    let upper = name.to_ascii_uppercase();
    recorded.contains(name)
        || (cfg!(windows) && recorded.iter().any(|r| r.eq_ignore_ascii_case(name)))
        || upper.ends_with("_API_KEY")
}

/// The names in this process's environment a model-run command must not see.
pub fn withheld_names() -> Vec<OsString> {
    let recorded = held()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    let passed: BTreeSet<String> = std::env::var(PASS_ENV)
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .collect();
    std::env::vars_os()
        .map(|(name, _)| name)
        .filter(|name| {
            name.to_str()
                .is_some_and(|name| withheld(name, &recorded, &passed))
        })
        .collect()
}

/// Removes the withheld variables from `command`.
pub fn scrub(command: &mut tokio::process::Command) -> &mut tokio::process::Command {
    for name in withheld_names() {
        command.env_remove(&name);
    }
    command
}

/// [`scrub`], for a command started in a pseudo-terminal.
pub fn scrub_pty(builder: &mut portable_pty::CommandBuilder) {
    for name in withheld_names() {
        builder.env_remove(<OsString as AsRef<OsStr>>::as_ref(&name));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|n| n.to_string()).collect()
    }

    #[test]
    fn provider_keys_and_recorded_variables_are_withheld() {
        let recorded = set(&["MY_GATEWAY_SECRET"]);
        let none = set(&[]);
        for name in [
            "ANTHROPIC_API_KEY",
            "OPENAI_API_KEY",
            "brave_api_key",
            "MY_GATEWAY_SECRET",
        ] {
            assert!(withheld(name, &recorded, &none), "{name}");
        }
        for name in ["PATH", "HOME", "GH_TOKEN", "API_KEY_PATH", "CARGO_HOME"] {
            assert!(!withheld(name, &recorded, &none), "{name}");
        }
    }

    #[test]
    fn a_passed_name_goes_through() {
        let passed = set(&["OPENAI_API_KEY"]);
        assert!(!withheld("OPENAI_API_KEY", &set(&[]), &passed));
        assert!(withheld("ANTHROPIC_API_KEY", &set(&[]), &passed));
    }

    #[tokio::test]
    async fn a_child_does_not_see_a_withheld_variable() {
        hold_back("TAURUS_TEST_CHILD_ENV_HELD");
        // Names no other test reads.
        std::env::set_var("TAURUS_TEST_CHILD_ENV_HELD", "secret");
        std::env::set_var("TAURUS_TEST_CHILD_ENV_KEPT", "visible");
        let (program, args): (&str, &[&str]) = if cfg!(windows) {
            ("cmd", &["/C", "set TAURUS_TEST_CHILD_ENV"])
        } else {
            ("sh", &["-c", "env | grep TAURUS_TEST_CHILD_ENV || true"])
        };
        let mut command = tokio::process::Command::new(program);
        command.args(args);
        let out = scrub(&mut command).output().await.unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(text.contains("TAURUS_TEST_CHILD_ENV_KEPT"), "{text}");
        assert!(!text.contains("TAURUS_TEST_CHILD_ENV_HELD"), "{text}");
    }
}
