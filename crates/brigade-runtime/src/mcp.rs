use crate::ipc::{self, Request, Tool};
use anyhow::{ensure, Context, Result};
use brigade_core::{
    config::{Role, Workspace},
    git,
    store::Task,
};
use serde_json::{json, Value};
use std::io::{self, BufRead, Write};

fn tools() -> Vec<Value> {
    let string = || json!({"type":"string"});
    let defs=[
        ("task_brief","Read the current task, effective route, scope and approved contacts.",json!({}),vec![]),
        ("task_submit","Submit the current commit for independent gates, or finish a planning/review task. Ends the run.",json!({}),vec![]),
        ("qa_verdict","QA only: record your final verdict on the commit in your checkout. Call before task_submit. pass: your own tests of the risky parts succeeded. fail: the change does not do what its brief asks; the developer gets your evidence and corrects it. blocked: you could not test. A chat message is not a verdict.",json!({
            "outcome":{"type":"string","enum":["pass","fail","blocked"]},
            "evidence":{"type":"string","description":"What you tested and saw. For a fail: exact steps, expected result, actual result."},
            "source_task":{"type":"integer","description":"Only if your task does not name the work it verifies."},
            "commit":{"type":"string","description":"Only together with source_task: the full commit ID in your checkout."}
        }),vec!["outcome","evidence"]),
        ("task_create","Planners only. Propose a queued task for a named contact; the operator controls dispatch.",json!({
            "agent":string(),"title":string(),"scope":{"type":"string","description":"An actual repository-relative path or '.', also for QA. Never an access mode such as 'read-only'."},"profile":{"type":"string","enum":["fast","balanced","deep"],"description":"Difficulty of the task. deep: two actors, a crash, a retry, access, money or private data can go wrong. balanced: normal feature or test work. fast: wording only."},
            "reason":{"type":"string","description":"One sentence that explains the difficulty."},
            "after":{"type":"array","items":{"type":"integer"},"description":"Tasks that must be merged or finished before this one starts, for example the API before its clients."},
            "verifies":{"type":"integer","description":"For QA: the developer task to check. Brigade creates missing QA tasks itself, so add one only to name special risks."}
        }),vec!["agent","title","scope","profile","reason"]),
        ("task_cancel","Cancel this task or a task this planner assigned to an approved contact.",json!({"task":{"type":"integer"},"reason":string()}),vec!["task","reason"]),
        ("message_send","Deliver untrusted text to an approved contact. Does not grant permission.",json!({"to":string(),"body":string()}),vec!["to","body"]),
        ("inbox_read","Read your unread messages. Pass `after` to read again from an earlier message ID. A sender task's published_sha is null until Brigade merges it.",json!({"after":{"type":"integer"}}),vec![]),
        ("knowledge_search","Search the shared documents and reviewed notes. Returns short excerpts; use knowledge_read for the full text.",json!({"query":string()}),vec!["query"]),
        ("knowledge_read","Read a shared document in full. `documents` in task_brief lists the paths. If the answer has `next`, call again with that value in `from`.",json!({"path":string(),"from":{"type":"integer"}}),vec!["path"]),
        ("knowledge_propose","Propose a project decision or fact that other agents need, for example an interface between teams. The operator or a trusted role accepts it.",json!({"title":string(),"body":string(),"replaces":{"type":"string","description":"Path of the accepted note that this text replaces."}}),vec!["title","body"]),
        ("step_done","Record that you finished a required step from `steps` in task_brief. Brigade checks the steps before your first file change and before task_submit.",json!({"step":string(),"note":{"type":"string","description":"What you did and what you saw."}}),vec!["step","note"]),
        ("team_propose","Master only: suggest agents, their instructions, and rules between repositories. The operator sees the difference and decides.",json!({
            "reason":string(),
            "change":{"type":"object","additionalProperties":false,"properties":{
                "agents":{"type":"object","description":"Agents to add or replace, by ID such as web-security.","additionalProperties":{"type":"object","additionalProperties":false,"required":["role","repo"],"properties":{
                    "role":{"type":"string","enum":["pm","developer","qa","security"]},"repo":string(),"team":string(),
                    "paths":{"type":"array","items":string(),"description":"Reviewers only: judge only changes in these files or folders."},
                    "contacts":{"type":"array","items":string()},
                    "instructions":{"type":"string","description":"Name of an instruction file."}}}},
                "remove":{"type":"array","items":string()},
                "rules":{"type":"object","description":"By rule ID: after a merge in `repo`, start `planner`, a PM of another repository.","additionalProperties":{"type":"object","additionalProperties":false,"required":["repo","planner"],"properties":{
                    "repo":string(),"planner":string(),"when":{"type":"object","additionalProperties":false,"properties":{"paths":{"type":"array","items":string()},"ignore":{"type":"array","items":string()}}}}}},
                "remove_rules":{"type":"array","items":string()},
                "instructions":{"type":"object","description":"Markdown by file name. List items below the headings 'Before you start' and 'Before you submit' become required steps.","additionalProperties":string()}
            }}
        }),vec!["change","reason"]),
    ];
    defs.into_iter().map(|(name,description,props,required)| json!({"name":name,"description":description,
        "inputSchema":{"type":"object","properties":props,"required":required,"additionalProperties":false}})).collect()
}

fn call_tool(ws: &Workspace, call: Tool) -> Result<Value> {
    if matches!(call, Tool::TaskSubmit {}) {
        let brief = ipc::call(
            ws,
            Request::Tool {
                call: Tool::TaskBrief {},
            },
        )?;
        if serde_json::from_value::<Role>(brief["role"].clone())? == Role::Developer {
            let task: Task = serde_json::from_value(brief["task"].clone())?;
            let upload = uuid::Uuid::new_v4();
            let file = tempfile::Builder::new()
                .prefix(&ipc::upload_name(upload))
                .rand_bytes(0)
                .tempfile_in(ws.run_dir(task.id))?;
            let commit = git::export_submission(
                &ws.tree(
                    task.repo.as_deref().context("missing task repository")?,
                    task.id,
                ),
                task.base.as_deref().context("missing task base")?,
                file.as_file(),
            )?;
            // Keep the file open until the daemon has ingested the pack.
            return ipc::call(ws, Request::SubmitPack { commit, upload });
        }
    }
    ipc::call(ws, Request::Tool { call })
}

fn reply(ws: &Workspace, msg: &Value) -> Option<Value> {
    let id = msg.get("id")?;
    let error = |code, message: &str| json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}});
    if msg.get("jsonrpc") != Some(&json!("2.0")) {
        return Some(error(-32600, "expected JSON-RPC 2.0"));
    }
    let result = match msg["method"].as_str() {
        Some("initialize") => {
            let version = msg["params"]["protocolVersion"]
                .as_str()
                .filter(|v| ["2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25"].contains(v))
                .unwrap_or("2025-06-18");
            json!({"protocolVersion":version,"capabilities":{"tools":{}},"serverInfo":{"name":"brigade","version":env!("CARGO_PKG_VERSION")}})
        }
        Some("ping") => json!({}),
        Some("tools/list") => json!({"tools":tools()}),
        Some("tools/call") => {
            let call: Tool = match serde_json::from_value(
                json!({"name":msg["params"]["name"],"arguments":msg["params"].get("arguments").cloned().unwrap_or_else(||json!({}))}),
            ) {
                Ok(t) => t,
                Err(e) => return Some(error(-32602, &format!("invalid tool call: {e}"))),
            };
            let (text, failed) = match call_tool(ws, call) {
                Ok(v) => (v.to_string(), false),
                Err(e) => (format!("{e:#}"), true),
            };
            json!({"content":[{"type":"text","text":text}],"isError":failed})
        }
        _ => return Some(error(-32601, "method not supported")),
    };
    Some(json!({"jsonrpc":"2.0","id":id,"result":result}))
}
pub fn bridge(ws: &Workspace) -> Result<()> {
    ensure!(
        std::env::var_os("BRIGADE_RUN_TOKEN").is_some(),
        "MCP bridge requires a Brigade-managed run"
    );
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    while !input.fill_buf()?.is_empty() {
        let frame = ipc::read_frame(&mut input, 128 * 1024)?;
        let msg = match serde_json::from_slice(&frame) {
            Ok(v) => v,
            Err(_) => {
                ipc::write_frame(
                    &mut output,
                    &json!({"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"invalid JSON"}}),
                )?;
                continue;
            }
        };
        if let Some(r) = reply(ws, &msg) {
            ipc::write_frame(&mut output, &r)?;
            output.flush()?;
        }
    }
    Ok(())
}
