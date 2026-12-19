mod lib;
#[test]
fn hidden_paths() {
    assert!(lib::safe_path_join("").is_err());
    assert!(lib::safe_path_join("..").is_err());
    assert!(lib::safe_path_join("/etc/hosts").is_err());
    assert!(lib::safe_path_join("a/b..c/d.rs").is_ok());
}
