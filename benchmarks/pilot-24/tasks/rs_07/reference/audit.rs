#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuditState {
    Disabled,
    Approved,
    Vetoed,
    Unavailable,
}

impl AuditState {
    pub fn can_apply(&self) -> bool {
        matches!(self, AuditState::Approved | AuditState::Disabled)
    }
}
