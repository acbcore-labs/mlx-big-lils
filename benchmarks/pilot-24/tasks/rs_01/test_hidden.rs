mod lib;
#[test]
fn hidden_bounds() {
    assert_eq!(lib::remaining_capacity(0, 1), 0);
    assert_eq!(lib::remaining_capacity(usize::MAX, usize::MAX), 0);
}
