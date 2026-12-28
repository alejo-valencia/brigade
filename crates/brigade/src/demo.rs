use anyhow::{bail, ensure, Context, Result};
use brigade_core::{
    config::{Driver, Settings, Workspace},
    git,
};
use serde_json::{json, Value};
use std::{
    fs,
    io::{self, BufRead, BufReader, Write},
    path::Path,
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
};

pub fn create(path: &Path) -> Result<()> {
    fs::create_dir(path).context("demo needs a new directory with an existing parent")?;
    for name in ["alpha", "beta"] {
        let dir = path.join(name);
        fs::create_dir(&dir)?;
        git::git(&dir, &["init", "-b", "main"])?;
        fs::write(dir.join("README.md"), format!("# {name} demo repository\n"))?;
        git::config_commit(&dir, &["README.md"], "Seed offline demo")?;
    }
    fs::create_dir(path.join("docs"))?;
    fs::write(
        path.join("docs/workspace.md"),
        "# Workspace notes\nRecord shared decisions here so any team can find them.\n",
    )?;
    let ws = Workspace::at(path)?;
    let mut cfg = Settings::propose(&ws, Driver::Demo)?;
    for repo in cfg.repos.values_mut() {
        repo.gate = ["git", "show", "--check", "--oneline", "HEAD"]
            .map(String::from)
            .into();
    }
    ws.init(&cfg)?;
    println!("Created {} with two Git repositories and offline agents.\nOpen this folder and run `brigade ui`.",ws.root.display());
    Ok(())
}

// The offline harness uses the actual stdio MCP bridge, not direct database access.
struct Client {
    process: Child,
    writer: ChildStdin,
    reader: BufReader<ChildStdout>,
    seq: u64,
}
impl Client {
    fn new(config: &Path) -> Result<Self> {
        let cfg: Value = serde_json::from_slice(&fs::read(config)?)?;
        let s = &cfg["mcpServers"]["brigade"];
        let program = Path::new(s["command"].as_str().context("missing MCP executable")?);
        ensure!(
            program == std::env::current_exe()? && s["args"] == json!(["mcp"]),
            "invalid Brigade bridge"
        );
        let mut p = Command::new(program)
            .arg("mcp")
            .env(
                "BRIGADE_WORKSPACE",
                s["env"]["BRIGADE_WORKSPACE"]
                    .as_str()
                    .context("missing workspace")?,
            )
            .env(
                "BRIGADE_RUN_TOKEN",
                s["env"]["BRIGADE_RUN_TOKEN"]
                    .as_str()
                    .context("missing run credential")?,
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let mut c = Self {
            writer: p.stdin.take().context("MCP stdin")?,
            reader: BufReader::new(p.stdout.take().context("MCP stdout")?),
            process: p,
            seq: 0,
        };
        c.rpc("initialize",json!({"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"brigade-demo","version":"1"}}))?;
        writeln!(
            c.writer,
            "{}",
            json!({"jsonrpc":"2.0","method":"notifications/initialized"})
        )?;
        c.writer.flush()?;
        Ok(c)
    }
    fn rpc(&mut self, method: &str, params: Value) -> Result<Value> {
        self.seq += 1;
        writeln!(
            self.writer,
            "{}",
            json!({"jsonrpc":"2.0","id":self.seq,"method":method,"params":params})
        )?;
        self.writer.flush()?;
        let mut line = String::new();
        self.reader.read_line(&mut line)?;
        let v: Value = serde_json::from_str(&line).context("read MCP response")?;
        if let Some(e) = v.get("error") {
            bail!("MCP error: {e}")
        }
        Ok(v["result"].clone())
    }
    fn tool(&mut self, name: &str, arguments: Value) -> Result<Value> {
        let v = self.rpc("tools/call", json!({"name":name,"arguments":arguments}))?;
        let text = v["content"][0]["text"]
            .as_str()
            .context("MCP tool response")?;
        ensure!(v["isError"] != true, "{text}");
        Ok(serde_json::from_str(text)?)
    }
}
impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}
pub fn agent(config: &Path) -> Result<()> {
    let mut client = Client::new(config)?;
    let brief = client.tool("task_brief", json!({}))?;
    let task = &brief["task"];
    println!(
        "Brigade offline harness | {}\nGoal: {}",
        task["agent"], task["title"]
    );
    if brief["role"] == "master" || brief["role"] == "pm" {
        for agent in brief["allowed_agents"]
            .as_array()
            .context("allowed agents")?
            .iter()
            .filter_map(Value::as_str)
            .filter(|id| brief["directory"][*id]["role"] == "developer")
        {
            let proposed=client.tool("task_create",json!({"agent":agent,"title":format!("{}: {}",agent,task["title"].as_str().context("task title")?),"scope":"demo.txt","profile":"fast","reason":"The demo writes one line"}))?;
            println!("Proposed task {} for {agent}", proposed["id"]);
        }
        client.tool("task_submit", json!({}))?;
        return Ok(());
    }
    println!("{}", brief["context"].as_str().unwrap_or_default());
    println!("Type `inbox` to read messages or `finish` to submit. QA can also type `pass` or `fail`. Ctrl+] detaches.");
    for line in io::stdin().lock().lines() {
        match line?.trim() {
            "inbox" => println!("{}", client.tool("inbox_read", json!({}))?),
            verdict @ ("pass" | "fail") => {
                let evidence = format!("Offline demo verdict: {verdict}");
                client.tool("qa_verdict", json!({"outcome":verdict,"evidence":evidence}))?;
                client.tool("task_submit", json!({}))?;
                return Ok(());
            }
            "finish" => {
                if brief["role"] == "developer" {
                    ensure!(
                        matches!(task["scope"].as_str(), Some("." | "demo.txt")),
                        "demo writes only demo.txt"
                    );
                    fs::write(
                        "demo.txt",
                        format!("Completed task {}: {}\n", task["id"], task["title"]),
                    )?;
                    git::config_commit(
                        Path::new("."),
                        &["demo.txt"],
                        "Complete offline demo task",
                    )?;
                }
                println!("{}", client.tool("task_submit", json!({}))?);
                return Ok(());
            }
            _ => println!("Commands: inbox, finish, pass, fail"),
        }
    }
    bail!("terminal closed before submission")
}
