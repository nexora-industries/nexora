#![cfg(unix)]

use serde_json::json;
use std::os::unix::fs::PermissionsExt;
use uuid::Uuid;

#[tokio::test]
async fn kubernetes_adapter_creates_waits_reads_logs_and_cleans_up() {
    let dir = std::env::temp_dir().join(format!("nexora-k8s-test-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    let script = dir.join("kubectl");
    std::fs::write(
        &script,
        r#"#!/bin/sh
printf '%s\n' "$*" >> "$NEXORA_K8S_TEST_LOG"
case "$1" in
  create|wait|delete) exit 0 ;;
  logs) echo "k8s-container-ok"; exit 0 ;;
  *) echo "unexpected $*" >&2; exit 1 ;;
esac
"#,
    )
    .unwrap();
    let mut permissions = std::fs::metadata(&script).unwrap().permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&script, permissions).unwrap();
    let log = dir.join("kubectl.log");
    unsafe {
        std::env::set_var("NEXORA_RUNNER_KUBECTL", &script);
        std::env::set_var("NEXORA_K8S_TEST_LOG", &log);
    }
    let job = nexora::runner::LeasedJob {
        id: Uuid::new_v4(),
        kind: "shell".into(),
        payload: json!({
            "namespace":"nexora",
            "image":"alpine:latest",
            "command":["sh","-c","echo k8s-ok"],
            "timeout_seconds":10
        }),
        lease_token: Uuid::new_v4(),
        attempt: 1,
        pool_kind: "kubernetes".into(),
        quota_cpu: 0.5,
        quota_memory_mb: 128,
    };
    let result = nexora::runner::execute_k8s(&job).await.unwrap();
    assert_eq!(result["adapter"], "k8s");
    assert_eq!(result["namespace"], "nexora");
    assert!(
        result["logs"]
            .as_str()
            .unwrap()
            .contains("k8s-container-ok")
    );
    let calls = std::fs::read_to_string(&log).unwrap();
    assert!(calls.contains("create job"), "{calls}");
    assert!(calls.contains("wait --for=condition=complete"), "{calls}");
    assert!(calls.contains("logs job/"), "{calls}");
    assert!(calls.contains("delete job"), "{calls}");
    std::fs::remove_dir_all(&dir).unwrap();
}
