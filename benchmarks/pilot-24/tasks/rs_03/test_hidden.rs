mod lib;
#[test]
fn hidden_dedup() {
    assert_eq!(lib::dedup_preserve_order(&[]), Vec::<i32>::new());
    assert_eq!(lib::dedup_preserve_order(&[9, 8, 9, 8, 7]), vec![9, 8, 7]);
}
