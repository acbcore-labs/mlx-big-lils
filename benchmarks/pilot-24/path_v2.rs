
// path-v2 extends the original hidden_paths test without changing its assertions.
#[test]
fn rejects_parent_components_at_each_position() {
    for path in ["../a", "a/../b", "a/b/..", "a//../b"] {
        assert!(lib::safe_path_join(path).is_err(), "accepted {:?}", path);
    }
}

#[test]
fn accepts_dots_inside_names() {
    for path in ["..cache/x", "a/b..c", "a/.../file", "dir/name.."] {
        assert!(lib::safe_path_join(path).is_ok(), "rejected {:?}", path);
    }
}
