//! A private tmux server and a workspace with two repositories.
#![allow(dead_code)]
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Output},
    thread::sleep,
    time::{Duration, Instant},
};

pub struct Stage {
    temp: tempfile::TempDir,
    pub root: PathBuf,
}
fn text(out: &Output) -> String {
    let all = [out.stdout.as_slice(), &out.stderr].concat();
    String::from_utf8(all).unwrap().trim().to_owned()
}
impl Stage {
    /// `copilot` is the program that starts instead of the Copilot CLI.
    pub fn new(copilot: &str) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap().join("harbor");
        let stage = Self { temp, root };
        for folder in ["tmux", "person", "bin"] {
            fs::create_dir(stage.path(folder)).unwrap();
        }
        stage.program("copilot", copilot);
        // The notifications of macOS.
        let note = "#!/bin/bash\nprintf '%s\\n' \"${@: -1}\" >> \"$(dirname \"$0\")/shown\"\n";
        stage.program("osascript", note);
        for repo in ["web", "ios"] {
            let folder = stage.root.join(repo);
            fs::create_dir_all(&folder).unwrap();
            fs::write(folder.join("README.md"), repo).unwrap();
            for args in [
                &["init", "-q", "-b", "main"][..],
                &["config", "user.name", "Harbor"],
                &["config", "user.email", "harbor@localhost"],
                &["config", "commit.gpgsign", "false"],
                &["add", "."],
                &["commit", "-qm", "Start"],
            ] {
                stage.git(repo, args);
            }
        }
        stage
    }
    pub fn path(&self, name: &str) -> PathBuf {
        self.temp.path().join(name)
    }
    pub fn program(&self, name: &str, script: &str) {
        let file = self.path("bin").join(name);
        fs::write(&file, script).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
    }
    fn command(&self, program: &str) -> Command {
        let mut command = Command::new(program);
        for name in [
            "TMUX",
            "TMUX_PANE",
            "BRIGADE_ROOT",
            "BRIGADE_TICKET",
            "GIT_CONFIG_COUNT",
        ] {
            command.env_remove(name);
        }
        let path = std::env::var("PATH").unwrap();
        command
            .env("PATH", format!("{}:{path}", self.path("bin").display()))
            .env("TMUX_TMPDIR", self.path("tmux"))
            // Older versions of tmux do not tell the programs in it that the terminal has all colors.
            .env("COLORTERM", "truecolor")
            .env("BRIGADE_PATIENCE", "6")
            .env("BRIGADE_MINUTE", "1")
            .current_dir(&self.root);
        command
    }
    /// Run `brigade` as the agent of a ticket, or as the user.
    pub fn run(&self, who: &str, args: &[&str]) -> Output {
        let mut command = self.command(env!("CARGO_BIN_EXE_brigade"));
        if who != "user" {
            command.env("BRIGADE_TICKET", who);
        }
        command.args(args).output().unwrap()
    }
    #[track_caller]
    pub fn ok(&self, who: &str, args: &[&str]) -> String {
        let out = self.run(who, args);
        assert!(out.status.success(), "{args:?}: {}", text(&out));
        text(&out)
    }
    #[track_caller]
    pub fn refused(&self, who: &str, args: &[&str]) -> String {
        let out = self.run(who, args);
        assert!(!out.status.success(), "{args:?} worked: {}", text(&out));
        text(&out)
    }
    #[track_caller]
    pub fn git(&self, repo: &str, args: &[&str]) -> String {
        let mut git = self.command("git");
        let out = git.arg("-C").arg(repo).args(args).output().unwrap();
        assert!(out.status.success(), "git {args:?}: {}", text(&out));
        text(&out)
    }
    pub fn tmux(&self, args: &[&str]) -> String {
        text(&self.command("tmux").arg("-u").args(args).output().unwrap())
    }
    /// The terminal of a person, in another tmux server. It starts with `brigade`.
    pub fn person(&self, args: &[&str]) -> String {
        let mut tmux = self.command("tmux");
        tmux.env("TMUX_TMPDIR", self.path("person"));
        text(&tmux.arg("-u").args(args).output().unwrap())
    }
    /// Click on a text on the screen of the person.
    pub fn person_clicks(&self, text: &str) {
        // tmux reads two clicks in 300 ms as a double click, also at different places.
        sleep(Duration::from_millis(400));
        let screen = self.person(&["capture-pane", "-p"]);
        let mut lines = screen.lines().enumerate();
        let (row, line) = lines.find(|(_, l)| l.contains(text)).unwrap();
        let column = line.split(text).next().unwrap().chars().count() + 1;
        for end in ["M", "m"] {
            self.person_uses_the_mouse(&format!("0;{column};{}{end}", row + 1));
        }
    }
    /// A mouse action in the form that a terminal sends: button, column, row, and M or m. It must
    /// arrive in one piece.
    pub fn person_uses_the_mouse(&self, action: &str) {
        self.person(&["set-buffer", "-b", "mouse", &format!("\x1b[<{action}")]);
        // New versions of tmux change control characters without -S. Old versions do not know -S,
        // and the first success deletes the buffer.
        for flags in ["-dS", "-d"] {
            self.person(&["paste-buffer", flags, "-b", "mouse"]);
        }
    }
    pub fn person_opens_the_queue(&self) {
        let inner = format!("TMUX_TMPDIR={}", self.path("tmux").display());
        let program = env!("CARGO_BIN_EXE_brigade");
        let run = ["env", "-u", "TMUX", "-u", "TMUX_PANE", &inner, program];
        let size = ["new-session", "-d", "-x", "150", "-y", "45"];
        self.person(&[&size[..], &run].concat());
    }
    pub fn person_types(&self, keys: &[&str]) {
        self.person(&[&["send-keys"], keys].concat());
    }
    pub fn person_sees(&self, text: &str) -> bool {
        self.person(&["capture-pane", "-p"]).contains(text)
    }
    /// The pane of a ticket, of `main` or of `:list`.
    pub fn pane(&self, name: &str) -> String {
        let list = self.tmux(&["list-panes", "-a", "-F", "#{@agent} #{pane_id}"]);
        let mut panes = list.lines().filter_map(|l| l.split_once(' '));
        panes.find(|p| p.0 == name).unwrap().1.to_owned()
    }
    pub fn file(&self, path: &str) -> String {
        fs::read_to_string(self.root.join(path)).unwrap_or_default()
    }
    pub fn branches(&self, repo: &str) -> Vec<String> {
        let list = self.git(
            repo,
            &["for-each-ref", "--format=%(refname:short)", "refs/heads"],
        );
        list.lines().map(str::to_owned).collect()
    }
    #[track_caller]
    pub fn until(&self, what: &str, mut ready: impl FnMut() -> bool) {
        let end = Instant::now() + Duration::from_secs(60);
        while !ready() {
            if Instant::now() > end {
                let panes = self.tmux(&["list-panes", "-a", "-F", "#{pane_id} #{@agent}"]);
                let screens = panes.lines().map(|p| {
                    let id = p.split(' ').next().unwrap();
                    format!("== {p}\n{}", self.tmux(&["capture-pane", "-p", "-t", id]))
                });
                let person = self.person(&["capture-pane", "-p"]);
                let screens = screens.collect::<Vec<_>>().join("\n");
                panic!("no {what}\n{screens}\n== the person sees\n{person}");
            }
            sleep(Duration::from_millis(150));
        }
    }
}
impl Drop for Stage {
    fn drop(&mut self) {
        // If this folder does not exist, tmux uses the server of the user, and closes all of its
        // sessions.
        for folder in ["tmux", "person"].map(|f| self.path(f)) {
            assert!(folder.is_dir(), "{} is missing", folder.display());
        }
        self.tmux(&["kill-server"]);
        self.person(&["kill-server"]);
    }
}
pub fn names(folder: &Path) -> Vec<String> {
    let list = fs::read_dir(folder).into_iter().flatten();
    let mut names: Vec<_> = list
        .map(|f| f.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}
