use std::{fs, process::Command};

#[test]
fn host_bundle_is_self_contained_and_never_overwrites_an_existing_directory() {
    let home = tempfile::tempdir().unwrap();
    let bundle = home.path().join("viewer");
    let export = || {
        Command::new(env!("CARGO_BIN_EXE_simon-says"))
            .current_dir(home.path())
            .args(["ui", "--export-v1"])
            .arg(&bundle)
            .output()
            .unwrap()
    };
    assert!(export().status.success());
    for entry in fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/ui/panel_web")).unwrap() {
        let source = entry.unwrap().path();
        if source
            .extension()
            .is_some_and(|ext| ext == "js" || ext == "css" || ext == "html")
        {
            let shipped = bundle.join("panel_web").join(source.file_name().unwrap());
            assert_eq!(fs::read(shipped).unwrap(), fs::read(source).unwrap());
        }
    }
    fs::write(bundle.join("viewer.py"), "keep").unwrap();
    assert!(!export().status.success());
    assert_eq!(
        fs::read_to_string(bundle.join("viewer.py")).unwrap(),
        "keep"
    );
}
