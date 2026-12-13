//! R1 gate: `lunac-daemon.exe --agent …` must behave exactly like `agent.exe …`.
//!
//! The single-file multi-mode backend must dispatch **before** any daemon
//! initialization: no TCP bind, no `{"port":…,"token":…,"pid":…}` handshake.
//! Today this proves the cheapest observable contract: `--version` prints the
//! agent version and exits 0.

use std::process::Command;

#[test]
fn daemon_agent_mode_prints_version_without_handshake() {
    let output = Command::new(env!("CARGO_BIN_EXE_lunac-daemon"))
        .args(["--agent", "--version"])
        .output()
        .expect("spawn lunac-daemon --agent --version");

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert!(
        output.status.success(),
        "expected exit 0, got {:?}\nstdout: {stdout}\nstderr: {stderr}",
        output.status
    );
    assert!(
        stdout.contains("agent 0.2.0"),
        "agent version banner missing; stdout={stdout:?} stderr={stderr:?}"
    );
    // A daemon handshake would be exactly this JSON object on stdout.
    for key in ["\"port\"", "\"token\"", "\"pid\""] {
        assert!(
            !stdout.contains(key),
            "daemon handshake leaked into agent mode ({key}): {stdout:?}"
        );
    }
}
