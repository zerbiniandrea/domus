//! File-based CLI cases (trycmd): each `tests/cmd/<case>.toml` runs the `domus` binary once
//! in a sandbox copy of `<case>.in/` (or of the tree named by `fs.base`) and compares exit
//! status, stdout and stderr with `<case>.stdout` / `<case>.stderr`. `[CWD]` in an expected
//! file stands for the sandbox. Regenerate with `TRYCMD=overwrite cargo test --test cmd`.

use std::fs;
use std::path::PathBuf;

#[test]
fn cli_cases() {
    // trycmd has no global "don't inherit the environment": each case must opt out itself,
    // or DOMUS_*, NO_COLOR, WAYLAND_DISPLAY… from the developer's shell would leak in.
    for entry in fs::read_dir("tests/cmd").unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "toml") {
            let case = fs::read_to_string(&path).unwrap();
            assert!(
                case.contains("env.inherit = false"),
                "{} must set `env.inherit = false`",
                path.display()
            );
        }
    }

    trycmd::TestCases::new()
        // Registered explicitly: trycmd silently skips a case whose binary it cannot find.
        .register_bin("domus", PathBuf::from(env!("CARGO_BIN_EXE_domus")))
        .default_bin_name("domus")
        .env("HOME", "/home/me")
        .env("PATH", "/usr/bin:/bin")
        .case("tests/cmd/*.toml");
}
