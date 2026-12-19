pub fn dedup_preserve_order(items: &[i32]) -> Vec<i32> {
    let mut v = items.to_vec();
    v.dedup();
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn removes_non_adjacent_dups() {
        assert_eq!(dedup_preserve_order(&[3, 1, 3, 2, 1]), vec![3, 1, 2]);
    }
}
