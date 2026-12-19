pub fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    &s[..max_bytes]
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn safe_on_multibyte() {
        assert_eq!(truncate_utf8("aé", 2), "a");
    }
}
