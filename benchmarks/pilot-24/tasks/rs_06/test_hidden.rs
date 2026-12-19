mod lib;
#[test]
fn hidden_median() {
    assert_eq!(lib::median_sorted(&[10]), Some(10.0));
    assert_eq!(lib::median_sorted(&[1, 2, 3, 4]), Some(2.5));
    assert_eq!(lib::median_sorted(&[]), None);
}
