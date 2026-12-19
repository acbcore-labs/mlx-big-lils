pub fn count_vowels(s: &str) -> usize {
    s.chars().filter(|c| matches!(c.to_ascii_lowercase(), 'a' | 'e' | 'i' | 'o' | 'u')).count()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn counts_mixed_case() {
        assert_eq!(count_vowels("Apple"), 2);
    }
}
