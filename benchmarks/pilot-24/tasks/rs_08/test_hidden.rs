mod lib;
#[test]
fn hidden_judge() {
    assert_eq!(lib::pick_or_fallback(Some(99), &[]), None);
    assert_eq!(lib::pick_or_fallback(None, &[3, 4]), Some(3));
}
