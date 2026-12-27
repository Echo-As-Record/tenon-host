use std::path::Path;
use tenon_host::manifest::{LoadError, MAX_MANIFEST_BYTES, ManifestError, PackageManifest};

const MINIMAL: &str = include_str!("fixtures/minimal/package.toml");

#[test]
fn directory_and_text_have_the_same_static_result() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/minimal");
    let pkg = PackageManifest::read_from(&root).unwrap();
    assert_eq!(pkg, MINIMAL.parse().unwrap());
    assert_eq!(pkg.id().as_str(), "demo.minimal");
    let worker = &pkg.modules()[0];
    assert_eq!(worker.id.as_str(), "demo.minimal.worker");
    assert_eq!(worker.command.program(), "./worker");
    assert!(worker.provides.is_empty() && worker.requires.is_empty());
    assert!(matches!(
        PackageManifest::read_from(root.join("absent")),
        Err(LoadError::Io(_))
    ));
}

#[test]
fn pipe_transport_requires_explicit_boolean_opt_in() {
    for (field, expected) in [("", false), ("pipe = true", true), ("pipe = false", false)] {
        let package: PackageManifest = format!("{MINIMAL}{field}").parse().unwrap();
        assert_eq!(package.modules()[0].pipe, expected);
    }
    for value in ["1", "'true'", "[]"] {
        let error = format!("{MINIMAL}pipe = {value}")
            .parse::<PackageManifest>()
            .unwrap_err();
        assert!(error.to_string().contains("modules[0].pipe"));
    }
}

#[test]
fn startup_timeout_is_an_optional_bounded_integer_per_module() {
    let parse =
        |value: &str| format!("{MINIMAL}startup_timeout_ms = {value}").parse::<PackageManifest>();
    assert_eq!(
        MINIMAL.parse::<PackageManifest>().unwrap().modules()[0].startup_timeout_ms,
        None
    );
    for ms in [1000, 300_000, 600_000] {
        assert_eq!(
            parse(&ms.to_string()).unwrap().modules()[0].startup_timeout_ms,
            Some(ms)
        );
    }
    for bad in [
        "-1", "0", "999", "600001", "'300000'", "300000.0", "true", "[]", "{}",
    ] {
        let error = parse(bad).unwrap_err();
        assert!(
            error.to_string().contains("modules[0].startup_timeout_ms"),
            "{bad}: {error}"
        );
    }
}

#[test]
fn delivery_paths_are_explicit_relative_names_not_patterns() {
    let parse = |list: &str| {
        MINIMAL
            .replace("[package]", &format!("[package]\nfiles = {list}"))
            .parse::<PackageManifest>()
    };
    assert!(
        MINIMAL
            .parse::<PackageManifest>()
            .unwrap()
            .files()
            .is_none()
    );
    let pkg = parse("['worker', '模型 1/', '.asset']").unwrap();
    assert_eq!(pkg.files().unwrap(), ["worker", "模型 1/", ".asset"]);
    for bad in [
        "[]",
        "'worker'",
        "[1]",
        "['']",
        "['/etc']",
        "['C:/a']",
        "['.']",
        "['./bin']",
        "['a/../b']",
        "['a//b']",
        "['a//']",
        "['a/./b']",
        r"['a\b']",
        "['**']",
        "['!tests']",
        "['a?']",
        "['[ab]']",
        r#"["a\u0000b"]"#,
    ] {
        assert!(
            matches!(parse(bad), Err(LoadError::Field { path, .. }) if path.starts_with("package.files")),
            "{bad}"
        );
    }
}

#[test]
fn documented_calculator_parses_and_matches() {
    let text = include_str!("../docs/architecture/model.md")
        .split_once("```toml\n")
        .unwrap()
        .1
        .split_once("```")
        .unwrap()
        .0;
    let pkg: PackageManifest = text.parse().unwrap();
    let [provider, consumer] = pkg.modules() else {
        panic!("expected two modules")
    };
    let required = &consumer.requires[0];
    assert!(!required.optional);
    assert!(consumer.requires[1].optional);
    assert_eq!(
        provider.provides[&required.service].matching(&required.version),
        Some("1.2".parse().unwrap())
    );
    assert_eq!(consumer.name.as_deref(), Some("计算器"));
}

#[test]
fn future_format_is_rejected_before_v1_fields_are_interpreted() {
    let error = "manifest_version = 2\n[future]"
        .parse::<PackageManifest>()
        .unwrap_err();
    assert!(matches!(
        error,
        LoadError::Invalid {
            source: ManifestError::UnsupportedFormat(2),
            ..
        }
    ));
    for prefix in [
        "",
        "manifest_version = '1'",
        "manifest_version = true",
        "manifest_version = 1.0",
    ] {
        assert!(
            MINIMAL
                .replace("manifest_version = 1", prefix)
                .parse::<PackageManifest>()
                .is_err()
        );
    }
}

#[test]
fn rejects_unknown_fields_at_every_core_level() {
    for (text, expected) in [
        (format!("extra = 1\n{MINIMAL}"), "extra"),
        (
            MINIMAL.replace("[package]", "[package]\nextra = 1"),
            "package.extra",
        ),
        (format!("{MINIMAL}prog = 'x'"), "modules[0].prog"),
        (format!("{MINIMAL}role = 'processor'"), "modules[0].role"),
        (
            format!("{MINIMAL}[[modules.requires]]\nservice='a.b'\nversion='1.0'\noptionl=true"),
            "modules[0].requires[0].optionl",
        ),
    ] {
        let error = text.parse::<PackageManifest>().unwrap_err();
        assert!(
            matches!(error, LoadError::Field { ref path, .. } if path == expected),
            "{error}"
        );
    }
}

#[test]
fn module_version_is_required_and_local_ids_cannot_override_ownership() {
    for (old, new) in [
        ("version = \"0.2.0\"", ""),
        ("version = \"1.0.0\"", ""),
        ("\"minimal\"", "'demo.minimal'"),
        ("\"worker\"", "'other.pkg.worker'"),
        ("protocol = \"1.0\"", "protocol = 1.0"),
        ("protocol = \"1.0\"", "protocol = '01.0'"),
        ("[\"./worker\"]", "['./worker', 2]"),
        ("[\"./worker\"]", "['../worker']"),
    ] {
        let text = MINIMAL.replace(old, new);
        assert_ne!(text, MINIMAL);
        assert!(text.parse::<PackageManifest>().is_err(), "{text}");
    }
}

#[test]
fn rejects_business_fields_instead_of_silently_discarding_them() {
    let tmp = tempfile::tempdir().unwrap();
    for suffix in [
        "extensions = {}",
        "extensions.demo = { role = 'example' }",
        "[modules.extensions.other]\nitems=[{ enabled=true, weight=1.5 }]",
        "[modules.extensions.Bad]",
        "[modules.extensions.'a.b']",
        "[modules.extensions.sample]\nrole='DO_NOT_ECHO'",
    ] {
        let input = format!("{MINIMAL}{suffix}");
        std::fs::write(tmp.path().join("package.toml"), &input).unwrap();
        for result in [
            input.parse::<PackageManifest>(),
            PackageManifest::read_from(tmp.path()),
        ] {
            let error = result.unwrap_err();
            assert!(matches!(error, LoadError::RemovedExtensions { module: 0 }));
            assert!(error.to_string().contains("modules[0].extensions"));
            assert!(!format!("{error} {error:?}").contains("DO_NOT_ECHO"));
        }
    }
}

#[test]
fn defaults_to_required_and_validates_offer_and_requirement_sets() {
    let req = "[[modules.requires]]\nservice='other.service'\nversion='1.0'\n";
    let pkg: PackageManifest = format!("{MINIMAL}{req}").parse().unwrap();
    assert!(!pkg.modules()[0].requires[0].optional);
    for suffix in [
        "provides.'demo.calc'=[]",
        "provides.'demo.calc'=['1.0','1.1']",
        "provides.'demo.calc'=['1.0']\nprovides.'demo.calc'=['2.0']",
        "requires={}",
        &format!("{req}{req}"),
        &format!("{req}optional='false'"),
        "[[modules]]\nid='worker'\nversion='1.0.0'\nprotocol='1.0'\ncommand=['./other']",
    ] {
        assert!(
            format!("{MINIMAL}{suffix}")
                .parse::<PackageManifest>()
                .is_err(),
            "{suffix}"
        );
    }
}

#[test]
fn rejects_excess_bytes_and_does_not_echo_bad_values() {
    let mut text = format!("{MINIMAL}#");
    text.push_str(&"a".repeat(MAX_MANIFEST_BYTES - text.len()));
    assert!(text.parse::<PackageManifest>().is_ok());
    text.push('x');
    assert!(matches!(
        text.parse::<PackageManifest>(),
        Err(LoadError::TooLarge)
    ));
    for text in [
        "invalid = 'DO_NOT_ECHO".to_owned(),
        MINIMAL.replace("./worker", "/DO_NOT_ECHO"),
    ] {
        let err = text.parse::<PackageManifest>().unwrap_err();
        assert!(!format!("{err} {err:?}").contains("DO_NOT_ECHO"));
    }
}
