use shamir_connect::common::time::ns;
use shamir_connect::server::lockout::Subnet;

use crate::connection::support::refusal_audit::RefusalAudit;

#[test]
fn a_refused_subnet_is_written_once_a_minute() {
    let audit = RefusalAudit::default();
    let (one, other) = (Subnet::V4([10, 0, 0]), Subnet::V4([10, 0, 1]));
    let start = 1_000 * ns::MINUTE;

    assert!(audit.is_due(one, start));
    assert!(!(1..1_000).any(|n| audit.is_due(one, start + n)));
    assert!(audit.is_due(other, start + 1));
    assert!(!audit.is_due(one, start + ns::MINUTE - 1));
    assert!(audit.is_due(one, start + ns::MINUTE));
    assert!(!audit.is_due(one, start + ns::MINUTE + 1));
}
