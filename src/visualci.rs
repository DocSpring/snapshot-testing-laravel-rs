//! Sending snapshots to [VisualCI](https://visualci.com) through its `visualci` command-line tool.
//!
//! This mirrors VisualCI's Ruby gem: each snapshot is copied to a staging folder and uploaded with
//! `visualci upload --manifest`. The build comes from `VISUALCI_BUILD_ID` (CI creates it before the tests run);
//! without one, this process creates a local build on first use. In a local run each test compares its snapshots
//! with `visualci compare --wait` when it ends, and fails listing every change with its link. In CI nothing fails:
//! changes wait for review on VisualCI.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use serde::Serialize;
use snapshot_diff::IgnoreRules;

/// One snapshot in an upload manifest, in the shape `visualci upload --manifest` reads.
#[derive(Clone, Debug, Serialize)]
pub(crate) struct Entry {
    pub name: String,
    pub path: PathBuf,
    pub platform: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub threshold: Option<f64>,
    /// `text`, `json` or `html` for text snapshots.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub format: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ignore: Option<IgnoreRules>,
}

/// The `visualci` CLI, as this process uses it.
pub(crate) struct VisualCi {
    cli: String,
    build: Mutex<Option<String>>,
    staging: PathBuf,
    count: AtomicUsize,
}

impl VisualCi {
    /// The client for this process. Its staging folder is under the run's artifacts folder.
    pub fn get(artifacts: &Path) -> &'static Self {
        static CLIENT: OnceLock<VisualCi> = OnceLock::new();
        CLIENT.get_or_init(|| Self {
            cli: std::env::var("VISUALCI_CLI").unwrap_or_else(|_| "visualci".into()),
            build: Mutex::new(std::env::var("VISUALCI_BUILD_ID").ok().filter(|id| !id.trim().is_empty())),
            staging: artifacts.join("visualci").join(std::process::id().to_string()),
            count: AtomicUsize::new(0),
        })
    }

    /// A local run: no `VISUALCI_BUILD_ID` came from CI, so each test checks its own snapshots as it ends.
    pub fn local() -> bool {
        std::env::var("VISUALCI_BUILD_ID").map_or(true, |id| id.trim().is_empty())
    }

    /// Copy content into the staging folder, so the test may reuse or delete its own file.
    pub fn stage(&self, file_name: &str, content: &[u8]) -> Result<PathBuf, String> {
        std::fs::create_dir_all(&self.staging)
            .map_err(|e| format!("creating {}: {e}", self.staging.display()))?;
        let path = self.staging.join(format!("{}-{file_name}", self.count.fetch_add(1, Ordering::Relaxed)));
        std::fs::write(&path, content).map_err(|e| format!("writing {}: {e}", path.display()))?;
        Ok(path)
    }

    /// The build's ID, creating a local build on first use when CI gave none.
    pub fn build_id(&self) -> Result<String, String> {
        let mut build = self.build.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(id) = build.as_ref() {
            return Ok(id.clone());
        }
        let out = self.run(&["build", "create", "--mode", "local", "--subset"])?;
        let id = out.lines().last().unwrap_or_default().trim().to_owned();
        if id.is_empty() {
            return Err("`visualci build create` printed no build ID".into());
        }
        *build = Some(id.clone());
        Ok(id)
    }

    /// Upload snapshots to the build.
    pub fn upload(&self, entries: &[Entry]) -> Result<(), String> {
        if entries.is_empty() {
            return Ok(());
        }
        let build = self.build_id()?;
        let manifest = self.stage(
            "manifest.json",
            &serde_json::to_vec(entries).map_err(|e| format!("writing the manifest: {e}"))?,
        )?;
        let manifest = manifest.to_string_lossy().into_owned();
        self.run(&["upload", "--manifest", &manifest, "--build", &build])?;
        Ok(())
    }

    /// Compare some of the build's snapshots now. Returns a line for each one that changed or is new, with its link.
    pub fn compare(&self, platform: &str, names: &[String]) -> Result<Vec<String>, String> {
        if names.is_empty() {
            return Ok(Vec::new());
        }
        let build = self.build_id()?;
        let mut args = vec!["compare", "--wait", "--build", &build, "--platform", platform];
        args.extend(names.iter().map(String::as_str));
        let output = Command::new(&self.cli)
            .args(&args)
            .output()
            .map_err(|e| self.spawn_error(&e))?;
        let stderr = String::from_utf8_lossy(&output.stderr);
        match output.status.code() {
            Some(0) => Ok(Vec::new()),
            Some(1) => Ok(String::from_utf8_lossy(&output.stdout)
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(str::to_owned)
                .collect()),
            Some(3) => {
                eprintln!("visualci: some snapshots were still rendering; the build compares them when it finishes");
                Ok(Vec::new())
            }
            _ => Err(format!("`visualci compare` failed: {}", stderr.trim())),
        }
    }

    /// Upload, then, in a local run, compare. Returns the changed snapshots' lines (always empty in CI).
    pub fn send(&self, platform: &str, entries: &[Entry]) -> Result<Vec<String>, String> {
        self.upload(entries)?;
        if !Self::local() {
            return Ok(Vec::new());
        }
        let names: Vec<String> = entries.iter().map(|e| e.name.clone()).collect();
        self.compare(platform, &names)
    }

    fn run(&self, args: &[&str]) -> Result<String, String> {
        let output = Command::new(&self.cli).args(args).output().map_err(|e| self.spawn_error(&e))?;
        let stderr = String::from_utf8_lossy(&output.stderr);
        if !output.status.success() {
            return Err(format!("`visualci {}` failed: {}", args[..args.len().min(2)].join(" "), stderr.trim()));
        }
        if !stderr.trim().is_empty() {
            eprintln!("{}", stderr.trim());
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    fn spawn_error(&self, error: &std::io::Error) -> String {
        if error.kind() == std::io::ErrorKind::NotFound {
            format!(
                "VISUALCI_TOKEN is set but the `{}` command wasn't found. Install it \
                 (https://visualci.com/docs/quick-start.md), or set VISUALCI_DISABLED=1 to compare with the files in \
                 the repository instead",
                self.cli
            )
        } else {
            format!("running `{}`: {error}", self.cli)
        }
    }
}

/// The failure message for changed snapshots, in VisualCI's words.
pub(crate) fn changed_message(lines: &[String]) -> String {
    let count = if lines.len() == 1 { "1 snapshot".to_owned() } else { format!("{} snapshots", lines.len()) };
    let list: Vec<String> = lines.iter().map(|line| format!("  {line}")).collect();
    format!(
        "VisualCI: {count} changed in this test. Approve on VisualCI if the change is right:\n{}",
        list.join("\n")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_manifest_matches_what_the_cli_reads() {
        let entry = Entry {
            name: "api/users/show".into(),
            path: "/tmp/0-text.json".into(),
            platform: String::new(),
            threshold: None,
            format: Some("json"),
            ignore: Some(IgnoreRules { json_paths: vec!["$.updated_at".into()], text_patterns: vec![] }),
        };
        let json = serde_json::to_value([entry]).unwrap();
        assert_eq!(
            json,
            serde_json::json!([{
                "name": "api/users/show",
                "path": "/tmp/0-text.json",
                "platform": "",
                "format": "json",
                "ignore": {"json_paths": ["$.updated_at"], "text_patterns": []}
            }])
        );
    }

    #[test]
    fn changes_are_listed_one_per_line() {
        let message = changed_message(&["a (local-linux) changed: https://x/1".into()]);
        assert_eq!(
            message,
            "VisualCI: 1 snapshot changed in this test. Approve on VisualCI if the change is right:\n  \
             a (local-linux) changed: https://x/1"
        );
        assert!(changed_message(&["a".into(), "b".into()]).starts_with("VisualCI: 2 snapshots changed"));
    }
}
