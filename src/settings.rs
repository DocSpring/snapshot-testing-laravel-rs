//! What a test run is configured to do, read from the environment.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// How snapshots are checked in this run.
#[derive(Clone, Debug)]
#[allow(clippy::struct_excessive_bools)] // independent switches, each from its own variable
pub(crate) struct Settings {
    /// The crate under test: `CARGO_MANIFEST_DIR` (Cargo and nextest set it when they run tests), else the current
    /// directory.
    pub root: PathBuf,
    /// Where failure artifacts go: `snapshot-testing` in the target directory (`CARGO_TARGET_DIR` when set, else the
    /// one the test binary runs from, else the crate's `target`).
    pub artifacts: PathBuf,
    /// `UPDATE_SNAPSHOTS` is set: write every snapshot as the new baseline instead of comparing.
    pub update: bool,
    /// `CI` is set: a missing baseline fails the test instead of being written.
    pub ci: bool,
    /// `SNAPSHOT_FAIL_FAST` or `VISUALCI_FAIL_FAST` is set: a browser test fails at its first changed screenshot
    /// instead of once at the end with every change.
    #[cfg_attr(not(feature = "browser"), allow(dead_code))]
    pub fail_fast: bool,
    /// `VISUALCI_TOKEN` is set and `VISUALCI_DISABLED` isn't: send snapshots to VisualCI instead of comparing them
    /// with files in the repository.
    pub visualci: bool,
    /// VisualCI runs locally: each test compares its snapshots when it ends and fails on a change. In CI nothing
    /// fails, and changes wait for review. `VISUALCI_MODE` (`local` or `ci`, which `visualci test` sets) decides,
    /// else `CI`.
    pub visualci_local: bool,
}

impl Settings {
    /// The settings for this process, read once.
    pub fn get() -> &'static Self {
        static SETTINGS: OnceLock<Settings> = OnceLock::new();
        SETTINGS.get_or_init(|| {
            let mut settings = Self::from_env(|name| std::env::var(name).ok());
            // Cargo names the target directory only at compile time, but a test binary always runs from
            // `<target>/<profile>/deps`, so this finds it in a workspace too, where it isn't next to the crate.
            if std::env::var_os("CARGO_TARGET_DIR").is_none()
                && let Some(target) = std::env::current_exe().ok().as_deref().and_then(target_of)
            {
                settings.artifacts = target.join("snapshot-testing");
            }
            settings
        })
    }

    /// Settings from a variable lookup (the environment, or a map in tests).
    pub fn from_env(var: impl Fn(&str) -> Option<String>) -> Self {
        let set = |name: &str| var(name).is_some_and(|value| truthy(&value));
        let root = var("CARGO_MANIFEST_DIR")
            .map(PathBuf::from)
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| PathBuf::from("."));
        let target = var("CARGO_TARGET_DIR").map_or_else(|| root.join("target"), |dir| root.join(dir));
        Self {
            artifacts: target.join("snapshot-testing"),
            root,
            update: set("UPDATE_SNAPSHOTS"),
            ci: set("CI"),
            fail_fast: set("SNAPSHOT_FAIL_FAST") || set("VISUALCI_FAIL_FAST"),
            visualci_local: match var("VISUALCI_MODE").map(|mode| mode.trim().to_ascii_lowercase()).as_deref() {
                Some("ci") => false,
                Some("local") => true,
                _ => !set("CI"),
            },
            visualci: var("VISUALCI_TOKEN").is_some_and(|token| !token.trim().is_empty()) && !set("VISUALCI_DISABLED"),
        }
    }

    /// Where text snapshots live: `tests/__snapshots__`.
    pub fn snapshots_dir(&self) -> PathBuf {
        self.root.join("tests").join("__snapshots__")
    }

    /// Where screenshots live: `tests/__screenshots__`.
    #[cfg_attr(not(feature = "browser"), allow(dead_code))]
    pub fn screenshots_dir(&self) -> PathBuf {
        self.root.join("tests").join("__screenshots__")
    }
}

/// A variable counts as set unless it's empty, `0`, `false`, `no` or `off`.
fn truthy(value: &str) -> bool {
    !matches!(value.trim().to_ascii_lowercase().as_str(), "" | "0" | "false" | "no" | "off")
}

/// The target directory of a test binary at `<target>/<profile>/deps/<binary>`.
fn target_of(executable: &Path) -> Option<PathBuf> {
    let deps = executable.parent()?;
    if deps.file_name()? != "deps" {
        return None;
    }
    Some(deps.parent()?.parent()?.to_path_buf())
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn settings(vars: &[(&str, &str)]) -> Settings {
        let vars: HashMap<String, String> = vars.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
        Settings::from_env(|name| vars.get(name).cloned())
    }

    #[test]
    fn flags_read_like_a_shell_would() {
        let s = settings(&[("CARGO_MANIFEST_DIR", "/app"), ("UPDATE_SNAPSHOTS", "1"), ("CI", "false")]);
        assert!(s.update);
        assert!(!s.ci);
        assert_eq!(s.snapshots_dir(), PathBuf::from("/app/tests/__snapshots__"));
        assert_eq!(s.artifacts, PathBuf::from("/app/target/snapshot-testing"));
    }

    #[test]
    fn visualci_needs_a_token_and_can_be_switched_off() {
        assert!(!settings(&[]).visualci);
        assert!(settings(&[("VISUALCI_TOKEN", "vci_x")]).visualci);
        assert!(!settings(&[("VISUALCI_TOKEN", "vci_x"), ("VISUALCI_DISABLED", "1")]).visualci);
        assert!(!settings(&[("VISUALCI_TOKEN", " ")]).visualci);
    }

    #[test]
    fn visualci_mode_comes_from_visualci_mode_then_ci() {
        assert!(settings(&[]).visualci_local);
        assert!(!settings(&[("CI", "true")]).visualci_local);
        assert!(settings(&[("CI", "true"), ("VISUALCI_MODE", "local")]).visualci_local);
        assert!(!settings(&[("VISUALCI_MODE", "ci")]).visualci_local);
        // A build ID alone (as `visualci test` gives a local run) doesn't make it CI.
        assert!(settings(&[("VISUALCI_BUILD_ID", "b_1")]).visualci_local);
    }

    #[test]
    fn a_test_binary_knows_its_target_dir() {
        let exe = Path::new("/work/target/debug/deps/browser-0123abcd");
        assert_eq!(target_of(exe), Some(PathBuf::from("/work/target")));
        assert_eq!(target_of(Path::new("/usr/bin/cargo")), None);
    }

    #[test]
    fn a_relative_target_dir_is_under_the_crate() {
        let s = settings(&[("CARGO_MANIFEST_DIR", "/app"), ("CARGO_TARGET_DIR", "/tmp/t")]);
        assert_eq!(s.artifacts, PathBuf::from("/tmp/t/snapshot-testing"));
        let s = settings(&[("CARGO_MANIFEST_DIR", "/app"), ("CARGO_TARGET_DIR", "build")]);
        assert_eq!(s.artifacts, PathBuf::from("/app/build/snapshot-testing"));
    }
}
