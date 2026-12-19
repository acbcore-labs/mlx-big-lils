#[path = "audit.rs"]
pub mod audit;
use self::audit::AuditState;

pub fn decide_apply(state: Option<AuditState>) -> bool {
    state.is_some_and(|s| s.can_apply())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fails_closed_on_unavailable() {
        assert!(!decide_apply(Some(AuditState::Unavailable)));
        assert!(decide_apply(Some(AuditState::Approved)));
    }
}
