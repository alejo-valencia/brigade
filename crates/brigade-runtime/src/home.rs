//! A private Copilot home for each run. Personal settings, such as an "allow all" permission
//! mode, personal hooks or other MCP servers, must not change what a team member may do.
use anyhow::{Context, Result};
use serde_json::{json, Map, Value};
use std::{
    fs,
    path::{Path, PathBuf},
};

const EVENTS: &[&str] = &[
    "sessionStart",
    "userPromptSubmitted",
    "preToolUse",
    "postToolUse",
    "notification",
    "agentStop",
    "errorOccurred",
];

fn quoted(path: &Path) -> Result<String> {
    let text = path
        .to_str()
        .context("Brigade needs a UTF-8 install path")?;
    Ok(format!("'{}'", text.replace('\'', r"'\''")))
}
/// Preferences that change the user's own history, not the agent's authority.
fn personal_preferences() -> Map<String, Value> {
    let read = || -> Option<Value> {
        let home = PathBuf::from(std::env::var_os("HOME")?);
        serde_json::from_slice(&fs::read(home.join(".copilot/settings.json")).ok()?).ok()
    };
    let mut kept = Map::new();
    if let Some(Value::Object(mut all)) = read() {
        if let Some(v) = all.remove("includeCoAuthoredBy") {
            kept.insert("includeCoAuthoredBy".into(), v);
        }
    }
    kept
}
/// File rules for the macOS sandbox of shell commands. The checkout, temporary files and the usual
/// tool caches are open. Everything else in the user's home is closed.
pub(crate) struct Sandbox {
    pub open: Vec<PathBuf>,
    pub readable: Vec<PathBuf>,
    pub closed: Vec<PathBuf>,
}
impl Sandbox {
    fn settings(&self) -> Value {
        json!({
            "enabled": true,
            "allowBypass": false,
            // The Brigade bridge must reach the host. Agents get no GitHub sign-in.
            "sandboxMcpServers": false,
            "auth": {"git": false, "gh": false},
            "userPolicy": {
                "filesystem": {
                    "readwritePaths": self.open,
                    "readonlyPaths": self.readable,
                    "deniedPaths": self.closed
                },
                "network": {"allowOutbound": true, "allowLocalNetwork": true},
                "seatbelt": {
                    "keychainAccess": false,
                    "extraMachLookups": [
                        "com.apple.bsd.dirhelper",
                        "com.apple.system.opendirectoryd.membership",
                        "com.apple.CoreSimulator.CoreSimulatorService",
                        "com.apple.CoreSimulator.simdiskimaged"
                    ]
                }
            }
        })
    }
}
pub(crate) fn create(run: &Path, checkout: &Path, sandbox: Option<&Sandbox>) -> Result<PathBuf> {
    let home = run.join("copilot");
    fs::create_dir_all(home.join("hooks"))?;
    let exe = quoted(&std::env::current_exe()?)?;
    let mut settings = personal_preferences();
    settings.insert("defaultPermissionMode".into(), "manual".into());
    settings.insert("memory".into(), false.into());
    settings.insert("notifications".into(), false.into());
    settings.insert(
        "statusLine".into(),
        json!({"type":"command","command":format!("{exe} hook status")}),
    );
    if let Some(sandbox) = sandbox {
        settings.insert("sandbox".into(), sandbox.settings());
    }
    let hooks: Map<_, _> = EVENTS
        .iter()
        .map(|e| {
            (
                (*e).to_owned(),
                json!([{"type":"command","command":format!("{exe} hook {e}"),"timeoutSec":10}]),
            )
        })
        .collect();
    let write = |name: &str, v: Value| fs::write(home.join(name), v.to_string());
    write("settings.json", Value::Object(settings))?;
    write(
        "config.json",
        json!({"trustedFolders":[checkout.canonicalize()?]}),
    )?;
    write("hooks/brigade.json", json!({"version":1,"hooks":hooks}))?;
    Ok(home)
}
