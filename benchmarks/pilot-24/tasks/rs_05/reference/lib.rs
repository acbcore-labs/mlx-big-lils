use std::path::{Component, Path};
pub fn safe_path_join(rel: &str) -> Result<String, &'static str> {
    if rel.trim().is_empty() {
        return Err("empty");
    }
    let p = Path::new(rel);
    if p.is_absolute() {
        return Err("absolute");
    }
    for comp in p.components() {
        if matches!(comp, Component::ParentDir | Component::RootDir) {
            return Err("traversal");
        }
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
