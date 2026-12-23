use std::{fs, os::unix::fs::symlink, path::Path};
use tenon_host::{deployment::Root, manifest::PackageManifest};

#[test]
fn exclusive_and_scoped() {
    let temp = tempfile::tempdir().unwrap();
    let p = temp.path();
    fs::copy("/bin/true", p.join("worker")).unwrap();
    let pkg: PackageManifest = include_str!("fixtures/minimal/package.toml")
        .parse()
        .unwrap();
    let m = &pkg.modules()[0];
    let file = p.join("config/demo.minimal.worker.toml");
    let old;
    {
        let root = Root::open(p).unwrap();
        assert!(Root::open(p.join(".")).is_err());
        fs::write(p.join("config/other.toml"), "private = true").unwrap();
        fs::write(&file, "answer = 42").unwrap();
        assert!(root.prepare(m, p).is_err());
        root.initialize_data(m).unwrap();
        let launch = root.prepare(m, p).unwrap();
        fs::write(&file, "answer = 7").unwrap();
        assert_eq!(launch.context()["config"], serde_json::json!({"answer":42}));
        let resources = &launch.context()["resources"];
        assert_eq!(resources.as_object().unwrap().len(), 4);
        old = resources["runtime"].as_str().unwrap().to_owned();
        fs::write(
            Path::new(resources["data"].as_str().unwrap()).join("saved"),
            "kept",
        )
        .unwrap();
    }
    assert!(!Path::new(&old).exists());
    let root = Root::open(p).unwrap();
    let launch = root.prepare(m, p).unwrap();
    assert_ne!(launch.context()["resources"]["runtime"], old);
    assert_eq!(launch.context()["config"]["answer"], 7);
    assert_eq!(
        fs::read_to_string(p.join("data/demo.minimal.worker/saved")).unwrap(),
        "kept"
    );
    for v in [
        "n = nan",
        "d = 2020-01-01",
        "n = 9007199254740992",
        "private = ",
    ] {
        fs::write(&file, v).unwrap();
        assert!(root.prepare(m, p).is_err());
    }
    fs::remove_file(&file).unwrap();
    symlink(p.join("config/other.toml"), &file).unwrap();
    assert!(root.prepare(m, p).is_err());
}
