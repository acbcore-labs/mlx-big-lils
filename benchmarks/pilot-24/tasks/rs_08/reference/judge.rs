pub fn select_valid_winner(chosen: Option<usize>, passing_ids: &[usize]) -> Option<usize> {
    if let Some(id) = chosen {
        if passing_ids.contains(&id) {
            return Some(id);
        }
    }
    passing_ids.first().copied()
}
