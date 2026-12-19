pub fn median_sorted(xs: &[i32]) -> Option<f64> {
    if xs.is_empty() {
        return None;
    }
    let mid = xs.len() / 2;
    if xs.len() % 2 == 1 {
        Some(xs[mid] as f64)
    } else {
        Some((xs[mid - 1] as f64 + xs[mid] as f64) / 2.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn handles_empty_and_even() {
        assert_eq!(median_sorted(&[]), None);
        assert_eq!(median_sorted(&[1, 3]), Some(2.0));
    }
}
