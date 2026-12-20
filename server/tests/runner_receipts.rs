use serde_json::json;
use uuid::Uuid;

fn leased_job() -> nexora::runner::LeasedJob {
    nexora::runner::LeasedJob {
        id: Uuid::new_v4(),
        kind: "deployment".into(),
        payload: json!({
            "deployment_id":Uuid::new_v4(),
            "deployment_attempt":3,
            "environment_sequence":7,
            "commit_oid":"0123456789abcdef0123456789abcdef01234567"
        }),
        lease_token: Uuid::new_v4(),
        attempt: 2,
        pool_kind: "docker".into(),
        quota_cpu: 1.0,
        quota_memory_mb: 512,
    }
}

#[test]
fn simulated_or_incomplete_receipts_cannot_be_attested() {
    let job = leased_job();
    let runner_id = Uuid::new_v4();
    let simulated = nexora::runner::attest_result(
        &job,
        runner_id,
        json!({"adapter":"simulate","simulated":true,"exit_code":0}),
    );
    assert!(simulated.is_err());
    let missing_exit =
        nexora::runner::attest_result(&job, runner_id, json!({"adapter":"docker","stdout":"done"}));
    assert!(missing_exit.is_err());
}

#[test]
fn real_receipt_is_bound_to_job_attempt_and_immutable_target() {
    let job = leased_job();
    let runner_id = Uuid::new_v4();
    let result = nexora::runner::attest_result(
        &job,
        runner_id,
        json!({
            "adapter":"docker",
            "exit_code":1,
            "runner_id":Uuid::new_v4(),
            "attempt":99,
            "commit_oid":"ffffffffffffffffffffffffffffffffffffffff"
        }),
    )
    .unwrap();
    assert_eq!(result["runner_id"], json!(runner_id));
    assert_eq!(result["job_id"], json!(job.id));
    assert_eq!(result["attempt"], 2);
    assert_eq!(result["deployment_attempt"], 3);
    assert_eq!(result["environment_sequence"], 7);
    assert_eq!(
        result["commit_oid"],
        "0123456789abcdef0123456789abcdef01234567"
    );
    assert_eq!(
        result["exit_code"], 1,
        "非零退出码必须原样保留，由业务层判定失败"
    );
}
