//! Runs the language test corpus on every target this machine has, exactly like `wear selftest`.

use std::path::Path;
use std::process::Command;

#[test]
fn corpus_passes_on_every_target() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let status = Command::new(env!("CARGO_BIN_EXE_wear"))
        .args(["selftest", "tests", "--msg", "en"])
        .current_dir(root)
        .status()
        .expect("the wear binary starts");
    assert!(status.success(), "wear selftest failed, see the output above");
}
