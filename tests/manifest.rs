use tenon_host::{
    manifest::{CommandSpec, ManifestError, ModuleManifest, PackageManifest, ServiceRequirement},
    version::OfferedVersions,
};

fn command(parts: &[&str]) -> Result<CommandSpec, ManifestError> {
    CommandSpec::new(parts.iter().map(|part| part.to_string()).collect())
}

fn module(id: &str) -> ModuleManifest {
    ModuleManifest {
        id: id.parse().unwrap(),
        version: "2.0.1".parse().unwrap(),
        name: None,
        description: None,
        protocol: "1.0".parse().unwrap(),
        command: command(&["./bin/calculator"]).unwrap(),
        startup_timeout_ms: None,
        pipe: false,
        provides: Default::default(),
        requires: vec![],
        allow_additional_requires: false,
    }
}

fn package(format: i64, modules: Vec<ModuleManifest>) -> Result<PackageManifest, ManifestError> {
    PackageManifest::new(
        format,
        "demo.calculator".parse().unwrap(),
        "1.1.0".parse().unwrap(),
        modules,
    )
}

fn requirement(service: &str, version: &str, optional: bool) -> ServiceRequirement {
    ServiceRequirement {
        service: service.parse().unwrap(),
        version: version.parse().unwrap(),
        optional,
    }
}

#[test]
fn command_preserves_argument_boundaries_without_expansion() {
    let args = ["", "a b", "$HOME", "*", "../input", "--flag; echo"];
    for path in [
        "./worker",
        "bin/worker",
        "./runtime/bin/python",
        "./app..v1",
    ] {
        let mut parts = vec![path];
        parts.extend(args);
        let spec = command(&parts).unwrap();
        assert_eq!(spec.program(), path);
        assert_eq!(spec.args(), args);
    }
    assert!(command(&["./worker"]).unwrap().args().is_empty());
}

#[test]
fn command_requires_an_explicit_package_relative_file() {
    assert_eq!(command(&[]), Err(ManifestError::MissingProgram));
    for path in [
        "",
        ".",
        "..",
        "./",
        "python",
        "/bin/tool",
        "//bin/tool",
        "../tool",
        "./../tool",
        "bin/../tool",
        "bin/..",
        "bin/",
        "bin/.",
    ] {
        assert_eq!(
            command(&[path]),
            Err(ManifestError::InvalidProgram),
            "{path}"
        );
    }
}

#[test]
fn command_rejects_nul_without_echoing_arguments() {
    for (index, parts) in [["./bad\0path", "arg"], ["./ok", "bad\0arg"]]
        .iter()
        .enumerate()
    {
        let error = command(parts).unwrap_err();
        assert_eq!(error, ManifestError::NulInCommand { index });
        assert!(!error.to_string().contains("bad"));
    }
}

#[test]
fn format_is_independent_of_package_and_module_versions() {
    let worker = module("demo.calculator.worker");
    for format in [-1, 0, 2, i64::MAX] {
        assert_eq!(
            package(format, vec![worker.clone()]),
            Err(ManifestError::UnsupportedFormat(format))
        );
    }
    let pkg = package(1, vec![worker]).unwrap();
    assert_eq!(pkg.id().as_str(), "demo.calculator");
    assert_eq!(pkg.version.to_string(), "1.1.0");
    assert_eq!(pkg.modules()[0].version.to_string(), "2.0.1");
}

#[test]
fn constructed_modules_cannot_bypass_startup_timeout_limits() {
    for ms in [999, 600_001, u64::MAX] {
        let mut m = module("demo.calculator.worker");
        m.startup_timeout_ms = Some(ms);
        assert_eq!(
            package(1, vec![m.clone()]),
            Err(ManifestError::InvalidStartupTimeout(m.id))
        );
    }
}

#[test]
fn modules_must_be_nonempty_unique_and_owned_by_the_exact_package() {
    assert_eq!(package(1, vec![]), Err(ManifestError::NoModules));
    for id in ["demo.calculator2.main", "other.calculator.main"] {
        assert_eq!(
            package(1, vec![module(id)]),
            Err(ManifestError::ForeignModule(id.parse().unwrap()))
        );
    }
    let a = module("demo.calculator.main");
    let mut b = a.clone();
    b.version = "3.0.0".parse().unwrap();
    assert_eq!(
        package(1, vec![a.clone(), b]),
        Err(ManifestError::DuplicateModule(a.id))
    );
}

#[test]
fn a_module_cannot_require_the_same_service_twice() {
    let mut m = module("demo.calculator.main");
    m.requires = vec![
        requirement("demo.logging", "1.0", false),
        requirement("demo.logging", "2.0", true),
    ];
    assert_eq!(
        package(1, vec![m.clone()]),
        Err(ManifestError::DuplicateRequirement {
            module: m.id,
            service: "demo.logging".parse().unwrap(),
        })
    );
}

#[test]
fn package_preserves_declaration_order_and_does_not_resolve_dependencies() {
    let mut provider = module("demo.calculator.main");
    provider.provides.insert(
        "demo.arithmetic".parse().unwrap(),
        OfferedVersions::new(["1.2".parse().unwrap(), "2.0".parse().unwrap()]).unwrap(),
    );
    let mut consumer = module("demo.calculator.consumer");
    consumer
        .requires
        .push(requirement("demo.arithmetic", "1.1", false));
    let external = requirement("other.logging", "1.0", false);
    provider.requires.push(external.clone());
    consumer.requires.push(external);
    let pkg = package(1, vec![provider, consumer]).unwrap();
    let [first, second] = pkg.modules() else {
        panic!("expected two modules")
    };
    let required = &second.requires[0];
    let actual = first.provides[&required.service].matching(&required.version);
    assert_eq!(actual, Some("1.2".parse().unwrap()));
}
