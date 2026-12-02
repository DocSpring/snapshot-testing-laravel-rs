//! Snapshot names.

/// The longest name allowed.
const MAX_LEN: usize = 200;

/// Check a snapshot name: slash-separated segments of letters, digits, `.`, `_` and `-`, such as
/// `dashboard/index/1440-light`. Names become file paths and VisualCI snapshot names, so they must be stable: no
/// counters or timestamps.
pub(crate) fn validate(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("a snapshot name can't be empty".into());
    }
    if name.len() > MAX_LEN {
        return Err(format!("snapshot name `{name}` is longer than {MAX_LEN} characters"));
    }
    for segment in name.split('/') {
        if segment.is_empty() {
            return Err(format!(
                "snapshot name `{name}` has an empty segment: don't start or end it with `/`, or use `//`"
            ));
        }
        if segment == "." || segment == ".." {
            return Err(format!("snapshot name `{name}` can't contain `.` or `..` segments"));
        }
        if let Some(c) = segment.chars().find(|c| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))) {
            return Err(format!(
                "snapshot name `{name}` contains `{c}`: use letters, digits, `.`, `_`, `-` and `/` between segments"
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::validate;

    #[test]
    fn stable_slash_separated_names_are_allowed() {
        for name in ["home", "dashboard/index/1440-light", "api/users/show.v2", "a_b-c"] {
            assert!(validate(name).is_ok(), "{name}");
        }
    }

    #[test]
    fn names_that_would_escape_or_break_paths_are_refused() {
        for name in ["", "/home", "home/", "a//b", "../secrets", "a/./b", "with space", "emoji/🎉", "back\\slash"] {
            assert!(validate(name).is_err(), "{name}");
        }
        assert!(validate(&"a".repeat(201)).is_err());
    }
}
