//! `ots mods` loads an example two-pack home (written here, as the files are `.sii`) and reports the def override.
//! The pack text is the same as the code blocks in docs/modding.md.

use std::path::{Path, PathBuf};
use std::process::Command;

fn manifest(name: &str, desc: &str) -> String {
    format!("SiiNunit\n{{\nmod_package : .package_name\n{{\n package_version: \"1.0\"\n display_name: \"{name}\"\n author: \"Open Truck Sim examples\"\n category[]: \"other\"\n mp_mod_optional: false\n description_file: \"{desc}\"\n}}\n}}\n")
}

fn unit(density: &str, note: &str, extra: &str) -> String {
    format!("SiiNunit\n{{\nots_example_tuning : tuning_demo\n{{\n traffic_density: {density}\n note: \"{note}\"\n}}\n{extra}}}\n")
}

fn write(p: &Path, text: &str) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

fn home(tag: &str) -> PathBuf {
    let h = std::env::temp_dir().join(format!("ots-mods-example-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&h);
    let (a, b) = (h.join("mod/ots_example_a"), h.join("mod/ots_example_b"));
    write(&a.join("manifest.sii"), &manifest("OTS Example A (def override)", "ots_example_a.txt"));
    write(&a.join("ots_example_a.txt"), "Example pack A: defines tuning_demo and only_in_a.");
    write(&a.join("def/ots_example/tuning.sii"), &unit("1.0", "from pack A", "ots_example_tuning : only_in_a\n{\n note: \"no conflict\"\n}\n"));
    write(&b.join("manifest.sii"), &manifest("OTS Example B (wins over A)", "ots_example_b.txt"));
    write(&b.join("ots_example_b.txt"), "Example pack B: redefines tuning_demo; loads after A, so B wins.");
    write(&b.join("def/ots_example/tuning_b.sii"), &unit("0.5", "from pack B", ""));
    h
}

fn run(h: &Path, extra: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_ots")).args(["mods", "--home"]).arg(h).arg("--no-base").args(extra).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn example_loads_and_b_wins() {
    let h = home("win");
    let s = run(&h, &["--tsv"]);
    let units: Vec<&str> = s.lines().filter(|l| l.starts_with("unit\t")).collect();
    assert_eq!(units.len(), 1, "{s}");
    let u = units[0];
    assert!(u.contains("tuning_demo") && u.find("ots_example_b").unwrap() < u.find("ots_example_a").unwrap(), "winner must come first: {u}");
    assert_eq!(s.lines().filter(|l| l.starts_with("file\t")).count(), 0, "{s}");
    assert!(!s.contains("only_in_a"), "{s}");
    let _ = std::fs::remove_dir_all(&h);
}

#[test]
fn example_mounts_both_without_problems() {
    let h = home("ok");
    let s = run(&h, &["--tsv"]);
    assert!(!s.lines().any(|l| l.starts_with("problem\t") || l.starts_with("not_mounted\t")), "{s}");
    assert!(s.contains("order\t1\tots_example_b\tmod") && s.contains("priority 1002") && s.contains("order\t2\tots_example_a\tmod") && s.contains("priority 1001"), "{s}");
    let _ = std::fs::remove_dir_all(&h);
}
