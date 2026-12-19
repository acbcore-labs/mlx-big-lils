pub fn safe_path_join(rel: &str) -> Result<String, &'static str> {
    if rel.starts_with('/') {
        return Err("absolute");
    }
    Ok(rel.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_parent_traversal() {
        assert!(safe_path_join("src/../etc/passwd").is_err());
        assert!(safe_path_join("src/main.rs").is_ok());
    }
}
