pub fn median_sorted(xs: &[i32]) -> Option<f64> {
    Some(xs[xs.len() / 2] as f64)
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
