pub fn remaining_capacity(capacity: usize, used: usize) -> usize {
    capacity.saturating_sub(used)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn saturates_at_zero() {
        assert_eq!(remaining_capacity(10, 4), 6);
        assert_eq!(remaining_capacity(5, 9), 0);
    }
}
