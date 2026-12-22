use brigade_core::git;
use std::{
    fs,
    path::{Path, PathBuf},
};

struct Copies {
    _tmp: tempfile::TempDir,
    target: PathBuf,
    worker: PathBuf,
    vault: PathBuf,
    base: String,
    stamp: String,
}

fn publish_current(c: &Copies) -> anyhow::Result<()> {
    let upload = tempfile::NamedTempFile::new()?;
    let sha = git::export_submission(&c.worker, &c.base, upload.as_file())?;
    git::accept_submission(&c.vault, upload.path(), &c.base, &sha, ".")?;
    let promotion = git::test_commit(&c.vault, &c.base, &sha, ".", |_| Ok(()))?;
    git::fast_forward(
        &c.target,
        "main",
        &c.base,
        &sha,
        &c.stamp,
        promotion,
        || Ok(()),
    )
}

#[test]
fn a_clean_tracked_directory_can_be_replaced_with_a_file() {
    let c = Copies::with_target(|repo| {
        fs::create_dir(repo.join("guide")).unwrap();
        fs::write(repo.join("guide/chapter"), "old\n").unwrap();
        git::config_commit(repo, &["guide"], "Keep a guide").unwrap();
    });
    fs::remove_file(c.worker.join("guide/chapter")).unwrap();
    fs::remove_dir(c.worker.join("guide")).unwrap();
    fs::write(c.worker.join("guide"), "one page\n").unwrap();
    git::config_commit(&c.worker, &["guide"], "Condense the guide").unwrap();
    // An unrelated ignored file should neither block the transition nor be lost.
    fs::write(c.target.join(".git/info/exclude"), "local.tmp\n").unwrap();
    fs::write(c.target.join("local.tmp"), "keep").unwrap();
    publish_current(&c).unwrap();
    assert_eq!(fs::read(c.target.join("guide")).unwrap(), b"one page\n");
    assert_eq!(fs::read(c.target.join("local.tmp")).unwrap(), b"keep");
}

#[test]
fn a_case_only_rename_is_not_an_untracked_collision() {
    let c = Copies::with_target(|repo| {
        // Keep this a pure rename on case-sensitive and case-insensitive hosts;
        // feature.txt also has a path-specific CRLF checkout rule.
        fs::write(repo.join("title.md"), "Heading\n").unwrap();
        git::config_commit(repo, &["title.md"], "Seed rename fixture").unwrap();
    });
    git::git(&c.worker, &["mv", "title.md", "intermediate-name"]).unwrap();
    git::git(&c.worker, &["mv", "intermediate-name", "TITLE.md"]).unwrap();
    git::git(&c.worker, &["commit", "-m", "Rename tracked file"]).unwrap();
    publish_current(&c).unwrap();
    assert!(git::git(&c.target, &["ls-tree", "--name-only", "HEAD"])
        .unwrap()
        .lines()
        .any(|p| p == "TITLE.md"));
}
impl Copies {
    fn new() -> Self {
        Self::with_target(|_| {})
    }
    fn with_target(configure: impl FnOnce(&Path)) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("owner repo");
        let worker = tmp.path().join("worker checkout");
        let vault = tmp.path().join("snapshot data");
        fs::create_dir(&target).unwrap();
        git::git(&target, &["init", "-b", "main"]).unwrap();
        fs::write(target.join("feature.txt"), "initial\r\n").unwrap();
        fs::write(
            target.join(".gitattributes"),
            "feature.txt -diff text eol=crlf\n",
        )
        .unwrap();
        git::config_commit(&target, &["feature.txt", ".gitattributes"], "seed").unwrap();
        git::git(
            &target,
            &[
                "remote",
                "add",
                "origin",
                "https://example.invalid/owner/project",
            ],
        )
        .unwrap();
        git::git(&target, &["config", "brigade.marker", "owner"]).unwrap();
        configure(&target);
        let base = git::base(&target, "main").unwrap();
        let stamp = git::prepare_task(&target, &worker, &vault, 9, "main", &base).unwrap();
        Self {
            _tmp: tmp,
            target,
            worker,
            vault,
            base,
            stamp,
        }
    }
    fn candidate(&self) -> (String, tempfile::NamedTempFile) {
        self.edit("feature.txt", b"candidate\n")
    }
    fn edit(&self, path: &str, contents: &[u8]) -> (String, tempfile::NamedTempFile) {
        fs::write(self.worker.join(path), contents).unwrap();
        git::config_commit(&self.worker, &[path], "change").unwrap();
        let f = tempfile::NamedTempFile::new().unwrap();
        let sha = git::export_submission(&self.worker, &self.base, f.as_file()).unwrap();
        (sha, f)
    }
    fn publish_edit(&self, path: &str, contents: &[u8]) -> anyhow::Result<()> {
        let (sha, pack) = self.edit(path, contents);
        git::accept_submission(&self.vault, pack.path(), &self.base, &sha, path).unwrap();
        let promotion = git::test_commit(&self.vault, &self.base, &sha, path, |_| Ok(())).unwrap();
        git::fast_forward(
            &self.target,
            "main",
            &self.base,
            &sha,
            &self.stamp,
            promotion,
            || Ok(()),
        )
    }
}

#[test]
fn only_reviewed_objects_cross_the_three_repository_boundaries() {
    let c = Copies::new();
    assert!(c.worker.join(".git").is_dir());
    assert!(!c.worker.join(".git/objects/info/alternates").exists());
    assert_eq!(git::git(&c.worker, &["remote"]).unwrap(), "");
    assert!(git::git(&c.worker, &["config", "--local", "--get", "brigade.marker"]).is_err());
    git::git(&c.worker, &["config", "brigade.marker", "worker"]).unwrap();
    assert_eq!(
        git::git(&c.target, &["config", "brigade.marker"]).unwrap(),
        "owner"
    );
    let (sha, pack) = c.candidate();
    assert!(git::git(&c.target, &["cat-file", "-e", &sha]).is_err());
    let corrupt = c.worker.join("bad.pack");
    fs::write(&corrupt, "not a Git pack").unwrap();
    assert!(git::accept_submission(&c.vault, &corrupt, &c.base, &sha, "feature.txt").is_err());
    assert!(git::accept_submission(&c.vault, pack.path(), &c.base, &sha, "other.txt").is_err());
    assert!(git::verify_snapshot(&c.vault, &c.base, &sha, ".", false).is_err());
    git::accept_submission(&c.vault, pack.path(), &c.base, &sha, "feature.txt").unwrap();
    let preview = git::verify_snapshot(&c.vault, &c.base, &sha, "feature.txt", true)
        .unwrap()
        .unwrap();
    assert!(preview.contains("+candidate"));
    let promotion = git::test_commit(&c.vault, &c.base, &sha, "feature.txt", |checkout| {
        let gate = checkout.path();
        assert!(gate.join(".git").is_dir());
        assert_eq!(git::git(gate, &["remote"])?, "");
        assert!(git::git(gate, &["config", "--local", "--get", "brigade.marker"]).is_err());
        git::git(gate, &["config", "brigade.marker", "gate"])?;
        Ok(())
    })
    .unwrap();
    assert!(!c.vault.join("config").exists() && !c.vault.join(".git").exists());
    assert!(git::git(&c.target, &["cat-file", "-e", &sha]).is_err());
    git::fast_forward(
        &c.target,
        "main",
        &c.base,
        &sha,
        &c.stamp,
        promotion,
        || Ok(()),
    )
    .unwrap();
    assert_eq!(git::base(&c.target, "main").unwrap(), sha);
}

#[test]
fn gate_cannot_leave_modified_tracked_files_and_target_settings_drift_blocks_merge() {
    let c = Copies::new();
    let (sha, pack) = c.candidate();
    git::accept_submission(&c.vault, pack.path(), &c.base, &sha, "feature.txt").unwrap();
    let err = git::test_commit(&c.vault, &c.base, &sha, "feature.txt", |gate| {
        fs::write(gate.path().join("feature.txt"), "changed by a test\n")?;
        Ok(())
    })
    .unwrap_err();
    assert!(err.to_string().contains("tracked files"), "{err}");
    git::verify_target(&c.target, "main", &c.stamp).unwrap();
    git::git(
        &c.target,
        &["config", "brigade.marker", "new owner setting"],
    )
    .unwrap();
    assert!(git::verify_target(&c.target, "main", &c.stamp)
        .unwrap_err()
        .to_string()
        .contains("settings"));
    assert_eq!(git::base(&c.target, "main").unwrap(), c.base);
}

#[test]
fn publication_preserves_ignored_operator_files() {
    let c = Copies::with_target(|repo| {
        fs::write(repo.join(".git/info/exclude"), "local-notes.txt\n").unwrap();
        fs::write(repo.join("local-notes.txt"), "operator draft\n").unwrap();
    });
    let err = c
        .publish_edit("local-notes.txt", b"reviewed notes\n")
        .unwrap_err();
    assert!(err.to_string().contains("local-notes.txt"), "{err:#}");
    assert_eq!(
        fs::read(c.target.join("local-notes.txt")).unwrap(),
        b"operator draft\n"
    );
    assert_eq!(git::base(&c.target, "main").unwrap(), c.base);
}

#[test]
fn sparse_targets_are_refused_before_work_starts() {
    let c = Copies::new();
    git::git(&c.target, &["config", "core.sparseCheckout", "true"]).unwrap();
    assert!(git::verify_target(&c.target, "main", &c.stamp)
        .unwrap_err()
        .to_string()
        .contains("sparse-checkout"));
    git::git(&c.target, &["config", "--unset", "core.sparseCheckout"]).unwrap();
    git::git(
        &c.target,
        &["update-index", "--skip-worktree", "feature.txt"],
    )
    .unwrap();
    assert!(git::verify_target(&c.target, "main", &c.stamp)
        .unwrap_err()
        .to_string()
        .contains("skip-worktree"));
}

#[test]
fn publication_rejects_different_target_checkout_bytes() {
    for attributes in [false, true] {
        let c = Copies::with_target(|repo| {
            if attributes {
                fs::write(
                    repo.join(".git/info/attributes"),
                    "runner.txt text eol=crlf\n",
                )
                .unwrap();
            } else {
                git::git(repo, &["config", "core.autocrlf", "true"]).unwrap();
            }
        });
        let err = c
            .publish_edit("runner.txt", b"first line\nsecond line\n")
            .unwrap_err();
        assert!(
            err.to_string().contains("materializes") && err.to_string().contains("runner.txt"),
            "{err:#}"
        );
        assert!(!c.target.join("runner.txt").exists());
        assert_eq!(git::base(&c.target, "main").unwrap(), c.base);
    }
}

#[test]
fn diff_escapes_controls_and_corrupt_stored_content_cannot_be_reviewed() {
    let c = Copies::new();
    fs::write(c.worker.join("feature.txt"), b"column\tvalue\0end\n").unwrap();
    git::config_commit(&c.worker, &["feature.txt"], "Include raw data").unwrap();
    let pack = tempfile::NamedTempFile::new().unwrap();
    let sha = git::export_submission(&c.worker, &c.base, pack.as_file()).unwrap();
    git::accept_submission(&c.vault, pack.path(), &c.base, &sha, "feature.txt").unwrap();
    let preview = git::verify_snapshot(&c.vault, &c.base, &sha, "feature.txt", true)
        .unwrap()
        .unwrap();
    assert!(
        preview.contains("+column\\tvalue") && !preview.contains('\0'),
        "{preview:?}"
    );
    fs::write(c.vault.join("submitted.pack"), b"interrupted snapshot copy").unwrap();
    assert!(git::verify_snapshot(&c.vault, &c.base, &sha, "feature.txt", true).is_err());
    assert_eq!(git::base(&c.target, "main").unwrap(), c.base);
}

#[test]
fn required_checkout_filters_are_rejected_before_a_harness_starts() {
    let c = Copies::new();
    fs::write(
        c.target.join(".gitattributes"),
        "feature.txt filter=content-store\n",
    )
    .unwrap();
    git::config_commit(
        &c.target,
        &[".gitattributes"],
        "Declare checkout requirement",
    )
    .unwrap();
    let base = git::base(&c.target, "main").unwrap();
    let error = git::prepare_task(
        &c.target,
        &c._tmp.path().join("second worker"),
        &c._tmp.path().join("second snapshot"),
        10,
        "main",
        &base,
    )
    .unwrap_err();
    assert!(error.to_string().contains("checkout filter"), "{error:#}");
}
