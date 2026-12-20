#![cfg(unix)]

use serde_json::json;
use std::os::unix::fs::PermissionsExt;
use uuid::Uuid;

#[tokio::test]
async fn vm_adapter_runs_batch_ssh_command() {
    let dir = std::env::temp_dir().join(format!("nexora-vm-test-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    let script = dir.join("ssh");
    std::fs::write(
        &script,
        r#"#!/bin/sh
printf '%s\n' "$*" >> "$NEXORA_VM_TEST_LOG"
echo "vm-ok"
"#,
    )
    .unwrap();
    let mut permissions = std::fs::metadata(&script).unwrap().permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&script, permissions).unwrap();
    let log = dir.join("ssh.log");
    unsafe {
        std::env::set_var("NEXORA_RUNNER_SSH", &script);
        std::env::set_var("NEXORA_VM_TEST_LOG", &log);
    }
    let job = nexora::runner::LeasedJob {
        id: Uuid::new_v4(),
        kind: "shell".into(),
        payload: json!({
            "host":"vm.example",
            "user":"deploy",
            "port":2222,
            "shell":"echo vm-ok",
            "timeout_seconds":10
        }),
        lease_token: Uuid::new_v4(),
        attempt: 1,
        pool_kind: "vm".into(),
        quota_cpu: 0.5,
        quota_memory_mb: 128,
    };
    let result = nexora::runner::execute_vm(&job).await.unwrap();
    assert_eq!(result["adapter"], "vm");
    assert_eq!(result["host"], "deploy@vm.example");
    assert_eq!(result["port"], 2222);
    assert!(result["stdout"].as_str().unwrap().contains("vm-ok"));
    let calls = std::fs::read_to_string(&log).unwrap();
    assert!(calls.contains("-o BatchMode=yes"), "{calls}");
    assert!(calls.contains("-p 2222"), "{calls}");
    assert!(calls.contains("deploy@vm.example"), "{calls}");
    assert!(calls.contains("echo vm-ok"), "{calls}");
    std::fs::remove_dir_all(&dir).unwrap();
}
