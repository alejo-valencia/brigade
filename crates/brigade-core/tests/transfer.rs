use brigade_core::git;
use std::{fs, path::PathBuf};

struct Copies {
    _tmp: tempfile::TempDir,
    target: PathBuf,
    worker: PathBuf,
    vault: PathBuf,
    base: String,
}
impl Copies {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("owner repo");
        let worker = tmp.path().join("worker checkout");
        let vault = tmp.path().join("review.git");
        fs::create_dir(&target).unwrap();
        git::git(&target, &["init", "-b", "main"]).unwrap();
        fs::write(target.join("feature.txt"), "initial\n").unwrap();
        git::config_commit(&target, &["feature.txt"], "seed").unwrap();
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
        let base = git::base(&target, "main").unwrap();
        git::prepare_task(&target, &worker, &vault, 9, &base).unwrap();
        Self {
            _tmp: tmp,
            target,
            worker,
            vault,
            base,
        }
    }
    fn candidate(&self) -> (String, tempfile::NamedTempFile) {
        fs::write(self.worker.join("feature.txt"), "candidate\n").unwrap();
        git::config_commit(&self.worker, &["feature.txt"], "change").unwrap();
        let f = tempfile::NamedTempFile::new().unwrap();
        let sha = git::export_submission(&self.worker, &self.base, f.as_file()).unwrap();
        (sha, f)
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
    assert!(git::verify_snapshot(&c.vault, &c.base, &sha, ".").is_err());
    git::accept_submission(&c.vault, pack.path(), &c.base, &sha, "feature.txt").unwrap();
    git::test_commit(&c.vault, &sha, |gate| {
        assert!(gate.join(".git").is_dir());
        assert_eq!(git::git(gate, &["remote"])?, "");
        assert!(git::git(gate, &["config", "--local", "--get", "brigade.marker"]).is_err());
        git::git(gate, &["config", "brigade.marker", "gate"])?;
        Ok(())
    })
    .unwrap();
    assert!(git::git(&c.vault, &["config", "--local", "--get", "brigade.marker"]).is_err());
    assert!(git::git(&c.target, &["cat-file", "-e", &sha]).is_err());
    git::fast_forward(
        &c.target,
        "main",
        &c.base,
        &sha,
        git::prepare_merge_pack(&c.vault, &c.base, &sha).unwrap(),
    )
    .unwrap();
    assert_eq!(git::base(&c.target, "main").unwrap(), sha);
}

#[test]
fn gate_cannot_leave_modified_tracked_files_and_target_settings_drift_blocks_merge() {
    let c = Copies::new();
    let (sha, pack) = c.candidate();
    git::accept_submission(&c.vault, pack.path(), &c.base, &sha, "feature.txt").unwrap();
    let err = git::test_commit(&c.vault, &sha, |gate| {
        fs::write(gate.join("feature.txt"), "changed by a test\n")?;
        Ok(())
    })
    .unwrap_err();
    assert!(err.to_string().contains("tracked files"), "{err}");
    git::verify_target(&c.target, &c.vault).unwrap();
    git::git(
        &c.target,
        &["config", "brigade.marker", "new owner setting"],
    )
    .unwrap();
    assert!(git::verify_target(&c.target, &c.vault)
        .unwrap_err()
        .to_string()
        .contains("settings"));
    assert_eq!(git::base(&c.target, "main").unwrap(), c.base);
}
