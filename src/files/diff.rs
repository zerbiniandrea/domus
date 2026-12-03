//! Unified diffs for plan output.

use similar::TextDiff;

const MISSING: &str = "/dev/null";

/// A unified diff from `old` to `new` (`None` = file missing), with `label` as the file
/// name in the header. Empty when the contents are equal; `"binary files differ"` when
/// either side is not UTF-8 text (or contains NUL bytes).
///
/// Only content is compared: a mode-only change yields an empty diff.
pub fn unified_diff(old: Option<&[u8]>, new: Option<&[u8]>, label: &str) -> String {
    if old == new {
        return String::new();
    }
    let (Some(old_text), Some(new_text)) = (as_text(old), as_text(new)) else {
        return format!("binary files differ: {label}\n");
    };
    let old_label = if old.is_some() { label } else { MISSING };
    let new_label = if new.is_some() { label } else { MISSING };
    TextDiff::from_lines(old_text, new_text)
        .unified_diff()
        .context_radius(3)
        .header(old_label, new_label)
        .to_string()
}

fn as_text(data: Option<&[u8]>) -> Option<&str> {
    match data {
        None => Some(""),
        Some(bytes) if bytes.contains(&0) => None,
        Some(bytes) => std::str::from_utf8(bytes).ok(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn equal_is_empty() {
        assert_eq!(unified_diff(Some(b"a\n"), Some(b"a\n"), "~/x"), "");
        assert_eq!(unified_diff(None, None, "~/x"), "");
    }

    #[test]
    fn changed_lines() {
        let old = b"one\ntwo\nthree\nfour\nfive\nsix\nseven\n";
        let new = b"one\ntwo\nthree\nFOUR\nfive\nsix\nseven\neight";
        insta::assert_snapshot!(unified_diff(Some(old), Some(new), "~/.config/app/conf"), @r"
        --- ~/.config/app/conf
        +++ ~/.config/app/conf
        @@ -1,7 +1,8 @@
         one
         two
         three
        -four
        +FOUR
         five
         six
         seven
        +eight
        \ No newline at end of file
        ");
    }

    #[test]
    fn missing_sides() {
        insta::assert_snapshot!(unified_diff(None, Some(b"new\n"), "/etc/x"), @r"
        --- /dev/null
        +++ /etc/x
        @@ -0,0 +1 @@
        +new
        ");
        insta::assert_snapshot!(unified_diff(Some(b"old\n"), None, "/etc/x"), @r"
        --- /etc/x
        +++ /dev/null
        @@ -1 +0,0 @@
        -old
        ");
    }

    #[test]
    fn binary() {
        assert_eq!(
            unified_diff(Some(b"a\0b"), Some(b"a\n"), "~/bin"),
            "binary files differ: ~/bin\n"
        );
        assert_eq!(
            unified_diff(Some(b"a\n"), Some(&[0xff, 0xfe]), "~/bin"),
            "binary files differ: ~/bin\n"
        );
        assert_eq!(
            unified_diff(None, Some(&[0xff]), "~/bin"),
            "binary files differ: ~/bin\n"
        );
    }
}
