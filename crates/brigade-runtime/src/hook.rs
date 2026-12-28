//! The `brigade hook` command. Copilot starts it for each event of a run and reads its answer.
use crate::ipc::{self, HookCall, Request, Usage};
use anyhow::{Context, Result};
use brigade_core::config::Workspace;
use serde_json::{json, Value};
use std::io::Read;

/// Keep only what the host needs. A tool call can contain a whole file.
fn read(event: &str, d: &Value) -> HookCall {
    let text = |v: &Value| v.as_str().map(str::to_owned);
    let number = |v: &Value| v.as_u64().unwrap_or_default();
    let args = &d["toolArgs"];
    let mut paths = Vec::new();
    // Tools of MCP servers are named "server-tool". Their paths are not files in the checkout.
    let files = !d["toolName"].as_str().is_some_and(|t| t.contains('-'));
    for key in ["path", "file_path", "new_path", "paths"]
        .into_iter()
        .filter(|_| files)
    {
        match &args[key] {
            Value::String(p) => paths.push(p.clone()),
            Value::Array(list) => paths.extend(list.iter().filter_map(text)),
            _ => {}
        }
    }
    // A file search can name another folder in its pattern.
    paths.extend(
        text(&args["pattern"])
            .filter(|p| d["toolName"] == "glob" && p.starts_with(['/', '~', '.'])),
    );
    if let Some(patch) = args
        .as_str()
        .or_else(|| args["patch"].as_str())
        .or_else(|| args["input"].as_str())
    {
        for line in patch.lines() {
            let target = [
                "*** Add File: ",
                "*** Update File: ",
                "*** Delete File: ",
                "*** Move to: ",
            ]
            .iter()
            .find_map(|p| line.strip_prefix(p));
            paths.extend(target.map(|p| p.trim().to_owned()));
        }
    }
    let window = &d["context_window"];
    HookCall {
        event: event.into(),
        tool: text(&d["toolName"]),
        paths,
        // Copilot also sends notifications that need no answer.
        message: matches!(
            d["notification_type"].as_str(),
            Some("permission_prompt" | "elicitation_dialog")
        )
        .then(|| text(&d["message"]))
        .flatten()
        // Errors of tools are normal work. Only errors of the model provider matter here.
        .or_else(|| {
            let model = d["errorContext"]
                .as_str()
                .is_none_or(|c| c != "tool_execution");
            (event == "errorOccurred" && model).then(|| text(&d["error"]["message"]))?
        })
        .map(|m| m.chars().take(300).collect()),
        command: (event == "postToolUse")
            .then(|| text(&args["command"]))
            .flatten()
            .map(|c| c.chars().take(2000).collect()),
        result: text(&d["toolResult"]["textResultForLlm"]).map(|r| {
            let skip = r.chars().count().saturating_sub(2000);
            r.chars().skip(skip).collect()
        }),
        usage: (event == "status").then(|| Usage {
            nano_aiu: number(&d["ai_used"]["total_nano_aiu"]),
            input: number(&window["total_input_tokens"]),
            output: number(&window["total_output_tokens"]),
            cached: number(&window["total_cache_read_tokens"]),
            context_tokens: number(&window["current_context_tokens"]),
            context_size: number(&window["context_window_size"]),
            version: text(&d["version"]),
        }),
    }
}
/// Prints the answer for the harness. A failed `preToolUse` hook denies the tool call, so an error
/// is the safe result there. Other events must never disturb the agent.
pub fn run(ws: &Workspace, event: &str) -> Result<()> {
    let answer = (|| -> Result<Value> {
        let mut input = Vec::new();
        std::io::stdin()
            .take(16 * 1024 * 1024)
            .read_to_end(&mut input)?;
        let payload: Value = serde_json::from_slice(&input).context("read the hook event")?;
        ipc::call(
            ws,
            Request::Hook {
                call: read(event, &payload),
            },
        )
    })();
    match (event, answer) {
        ("status", answer) => println!(
            "{}",
            answer
                .ok()
                .and_then(|v| v["line"].as_str().map(str::to_owned))
                .unwrap_or_else(|| "Brigade host is not available".into())
        ),
        ("preToolUse", answer) => println!("{}", answer?),
        (_, answer) => println!("{}", answer.unwrap_or_else(|_| json!({}))),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edit_targets_are_found_in_every_tool_format() {
        let paths = |d: Value| read("preToolUse", &json!({"toolName":"x","toolArgs":d})).paths;
        assert_eq!(
            paths(json!({"path":"src/a.rs","file_text":"x"})),
            ["src/a.rs"]
        );
        let patch = "*** Begin Patch\n*** Update File: src/a.rs\n@@\n-x\n+y\n*** Move to: ../b.rs\n*** Add File: c.rs\n+z\n*** End Patch";
        for form in [json!(patch), json!({"patch":patch}), json!({"input":patch})] {
            assert_eq!(paths(form), ["src/a.rs", "../b.rs", "c.rs"]);
        }
        assert!(paths(json!({"command":"cargo test"})).is_empty());
    }

    #[test]
    fn a_document_name_is_not_a_file_to_edit() {
        let call =
            json!({"toolName":"brigade-knowledge_read","toolArgs":{"path":"docs/contract.md"}});
        assert!(read("preToolUse", &call).paths.is_empty());
    }

    #[test]
    fn only_real_questions_ask_for_the_operator() {
        let asks = |kind| {
            read(
                "notification",
                &json!({"notification_type":kind,"message":"Path permission needed: /etc/hosts"}),
            )
            .message
        };
        assert_eq!(
            asks("permission_prompt").as_deref(),
            Some("Path permission needed: /etc/hosts")
        );
        assert!(asks("agent_completed").is_none());
    }

    #[test]
    fn a_status_report_carries_credits_and_context() {
        let call = read(
            "status",
            &json!({"version":"1.2.3","ai_used":{"total_nano_aiu":5_500_000_000u64,"formatted":"5.5"},
                "context_window":{"total_input_tokens":900,"total_output_tokens":80,"total_cache_read_tokens":700,
                "current_context_tokens":400,"context_window_size":1000}}),
        );
        let usage = call.usage.unwrap();
        assert_eq!(
            (
                usage.nano_aiu,
                usage.input,
                usage.cached,
                usage.context_tokens
            ),
            (5_500_000_000, 900, 700, 400)
        );
    }
}
