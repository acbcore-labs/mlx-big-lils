pub fn select_valid_winner(chosen: Option<usize>, passing_ids: &[usize]) -> Option<usize> {
    chosen.filter(|id| passing_ids.contains(id))
}
