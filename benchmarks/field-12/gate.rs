//! Offline E1 adapter. The caller reconstructs a clean Git base, rechecks
//! the archived visible result and sends only the winning diff on stdin.
use mlx_swarm::{
    config::SwarmConfig,
    finalize::{self, AuditOutcome, OracleKind, ProposedPatch},
};
use std::io::{self, Read};

fn main() -> Result<(), String> {
    let args: Vec<_> = std::env::args().collect();
    let mut diff = String::new();
    io::stdin()
        .read_to_string(&mut diff)
        .map_err(|e| e.to_string())?;
    let proposal = ProposedPatch {
        base_tree_hash: args[1].clone(),
        diff,
        changed_paths: args[2].split(',').map(str::to_string).collect(),
        oracle_kind: OracleKind::TestsPassed,
        oracle_passed: true,
        tests_before: None,
        tests_after: None,
    };
    let cfg = SwarmConfig {
        offline_only: true,
        mutation_floor_pct: (!matches!(std::env::var("FIELD_GATE").as_deref(), Ok("contracts")))
            .then_some(50),
        ..Default::default()
    };
    let verified = finalize::verify_mechanical_pins(proposal, &args[4..]);
    let (decision, evidence) = finalize::decide(
        &cfg,
        std::path::Path::new("."),
        "HEAD",
        &args[3],
        verified.ok(),
        finalize::Review {
            audit: AuditOutcome::Disabled,
            blocked: false,
            probe: None,
        },
    )?;
    let e = evidence.unwrap_or_default();
    println!(
        "{},{},{},{},{},{}",
        decision.label(),
        decision.reason(),
        e.static_passed,
        e.attempted,
        e.killed,
        e.survived
    );
    Ok(())
}
