mod lib;
#[test]
fn hidden_utf8() {
    assert_eq!(lib::truncate_utf8("🦀rust", 2), "");
    assert_eq!(lib::truncate_utf8("🦀rust", 4), "🦀");
    assert_eq!(lib::truncate_utf8("ok", 10), "ok");
}
