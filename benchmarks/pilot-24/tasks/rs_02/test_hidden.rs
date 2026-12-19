mod lib;
#[test]
fn hidden_vowels() {
    assert_eq!(lib::count_vowels("AEIOUaeiou"), 10);
    assert_eq!(lib::count_vowels("rhythm"), 0);
}
