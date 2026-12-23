use std::process::Command;

#[test]
fn version_matches_package() {
    let output = Command::new(env!("CARGO_BIN_EXE_tenon"))
        .arg("--version")
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(
        output.stdout,
        format!("tenon {}\n", env!("CARGO_PKG_VERSION")).as_bytes()
    );
    assert!(output.stderr.is_empty());
}

#[test]
fn invalid_arguments_report_usage_only_on_stderr() {
    for args in [&[][..], &["--unknown"], &["--version", "extra"]] {
        let output = Command::new(env!("CARGO_BIN_EXE_tenon"))
            .args(args)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert!(output.stdout.is_empty(), "{args:?}");
        assert_eq!(
            String::from_utf8(output.stderr).unwrap(),
            "usage: tenon --version | tenon --root DIR COMMAND\n",
            "{args:?}"
        );
    }
}
