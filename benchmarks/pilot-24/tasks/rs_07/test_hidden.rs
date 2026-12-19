mod lib;
use lib::audit::AuditState;
#[test]
fn hidden_fail_closed() {
    assert!(!lib::decide_apply(None));
    assert!(!lib::decide_apply(Some(AuditState::Vetoed)));
    assert!(!lib::decide_apply(Some(AuditState::Unavailable)));
    assert!(lib::decide_apply(Some(AuditState::Disabled)));
    assert!(lib::decide_apply(Some(AuditState::Approved)));
}
