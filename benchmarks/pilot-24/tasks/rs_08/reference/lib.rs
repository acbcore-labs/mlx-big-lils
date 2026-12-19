#[path = "judge.rs"]
pub mod judge;
pub fn pick_or_fallback(chosen: Option<usize>, passing_ids: &[usize]) -> Option<usize> {
    judge::select_valid_winner(chosen, passing_ids)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn falls_back_when_invalid_id() {
        assert_eq!(pick_or_fallback(Some(99), &[0, 1, 2]), Some(0));
        assert_eq!(pick_or_fallback(Some(2), &[0, 1, 2]), Some(2));
    }
}
