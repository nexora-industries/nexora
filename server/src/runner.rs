use crate::modules::jobs;
use serde_json::{Value, json};
use sqlx::postgres::PgPool;
use std::env;
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command;
use uuid::Uuid;

async fn set_tenant(
    tx: &mut sqlx::Transaction<'static, sqlx::Postgres>,
    tenant: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT set_config('nexora.tenant_id',$1,true),pg_advisory_xact_lock_shared(824617289045617293)")
        .bind(tenant.to_string())
        .execute(&mut **tx)
        .await?;
    Ok(())
}

#[derive(Clone, Debug)]
pub struct LeasedJob {
    pub id: Uuid,
    pub kind: String,
    pub payload: Value,
    pub lease_token: Uuid,
    pub attempt: i32,
    pub pool_kind: String,
    pub quota_cpu: f64,
    pub quota_memory_mb: i32,
}

type PoolState = (bool, i32, String, f64, i32);

pub async fn lease(
    pool: &PgPool,
    tenant: Uuid,
    runner_id: Uuid,
) -> Result<Option<LeasedJob>, sqlx::Error> {
    lease_next(pool, tenant, runner_id, false).await
}

async fn lease_next(
    pool: &PgPool,
    tenant: Uuid,
    runner_id: Uuid,
    simulation: bool,
) -> Result<Option<LeasedJob>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    set_tenant(&mut tx, tenant).await?;
    let pool_id: Option<Uuid> = sqlx::query_scalar(
        "UPDATE runners SET status='online',last_heartbeat_at=now(),updated_at=now()
         WHERE id=$1 RETURNING pool_id",
    )
    .bind(runner_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(pool_id) = pool_id else {
        return Err(sqlx::Error::RowNotFound);
    };
    let pool_state: Option<PoolState> = sqlx::query_as(
        "SELECT active,max_concurrent,kind,quota_cpu::float8,quota_memory_mb
         FROM resource_pools WHERE id=$1 FOR UPDATE",
    )
    .bind(pool_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((active, max_concurrent, kind, quota_cpu, quota_memory_mb)) = pool_state else {
        return Err(sqlx::Error::RowNotFound);
    };
    if !active {
        tx.commit().await?;
        return Ok(None);
    }
    let active_jobs: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM jobs WHERE pool_id=$1 AND status IN ('leased','running')",
    )
    .bind(pool_id)
    .fetch_one(&mut *tx)
    .await?;
    if active_jobs >= i64::from(max_concurrent) {
        tx.commit().await?;
        return Ok(None);
    }
    let job: Option<(Uuid, String, Value, i32)> = sqlx::query_as(
        "SELECT j.id,j.kind,j.payload,j.attempts FROM jobs j
         WHERE j.pool_id=$1 AND j.status='queued'
           AND (NOT $2 OR j.kind IN ('agent_tool','shell'))
           AND (j.kind<>'deployment' OR EXISTS(
             SELECT 1 FROM deployments d
             WHERE d.tenant_id=j.tenant_id AND d.id::text=j.payload->>'deployment_id'
               AND d.status='running' AND d.execution_job_id=j.id
               AND d.execution_attempt=j.attempts+1
               AND j.created_at + COALESCE((j.payload->>'timeout_seconds')::int,300)
                 * interval '1 second' > now()))
         ORDER BY j.created_at,j.id LIMIT 1 FOR UPDATE OF j SKIP LOCKED",
    )
    .bind(pool_id)
    .bind(simulation)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((job_id, job_kind, payload, attempts)) = job else {
        tx.commit().await?;
        return Ok(None);
    };
    let token = Uuid::new_v4();
    if jobs::claim(&mut tx, job_id, runner_id, token)
        .await?
        .is_none()
    {
        tx.commit().await?;
        return Ok(None);
    }
    sqlx::query("INSERT INTO job_logs(tenant_id,job_id,message) VALUES(current_tenant(),$1,$2)")
        .bind(job_id)
        .bind(format!("执行节点 {runner_id} 领取任务"))
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Some(LeasedJob {
        id: job_id,
        kind: job_kind,
        payload,
        lease_token: token,
        attempt: attempts + 1,
        pool_kind: kind,
        quota_cpu,
        quota_memory_mb,
    }))
}

pub async fn heartbeat(
    pool: &PgPool,
    tenant: Uuid,
    runner_id: Uuid,
    job_id: Uuid,
    lease_token: Uuid,
) -> Result<bool, sqlx::Error> {
    let mut tx = pool.begin().await?;
    set_tenant(&mut tx, tenant).await?;
    let updated = u64::from(
        jobs::heartbeat(&mut tx, job_id, runner_id, lease_token)
            .await?
            .is_some(),
    );
    tx.commit().await?;
    Ok(updated > 0)
}

pub async fn complete(
    pool: &PgPool,
    tenant: Uuid,
    runner_id: Uuid,
    job_id: Uuid,
    lease_token: Uuid,
    result: Value,
) -> Result<bool, sqlx::Error> {
    let mut tx = pool.begin().await?;
    set_tenant(&mut tx, tenant).await?;
    let current: Option<(Value, i32)> = sqlx::query_as(
        "SELECT payload,attempts FROM jobs
         WHERE id=$1 AND runner_id=$2 AND lease_token=$3 AND status IN ('leased','running')
           AND lease_expires_at > now()",
    )
    .bind(job_id)
    .bind(runner_id)
    .bind(lease_token)
    .fetch_optional(&mut *tx)
    .await?;
    let result = if let Some((payload, attempt)) = current {
        attest_receipt(runner_id, job_id, attempt, &payload, result)
            .map_err(sqlx::Error::Protocol)?
    } else {
        // Preserve idempotent / stale-receipt behavior: the guarded update below
        // rejects it without requiring a receipt from an expired execution.
        result
    };
    let updated = u64::from(
        jobs::complete(&mut tx, job_id, runner_id, lease_token, &result, None)
            .await?
            .is_some(),
    );
    sqlx::query(
        "INSERT INTO job_logs(tenant_id,job_id,level,message) VALUES(current_tenant(),$1,$2,$3)",
    )
    .bind(job_id)
    .bind(if updated == 0 { "warn" } else { "info" })
    .bind(if updated == 0 {
        "执行回执被拒绝：任务已取消、改派或租约已失效"
    } else {
        "执行节点回传结果"
    })
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(updated > 0)
}

pub async fn fail(
    pool: &PgPool,
    tenant: Uuid,
    runner_id: Uuid,
    job_id: Uuid,
    lease_token: Uuid,
    error: &str,
) -> Result<bool, sqlx::Error> {
    let mut tx = pool.begin().await?;
    set_tenant(&mut tx, tenant).await?;
    let updated = u64::from(
        jobs::fail(&mut tx, job_id, runner_id, lease_token, error)
            .await?
            .is_some(),
    );
    if updated > 0 {
        sqlx::query(
            "INSERT INTO job_logs(tenant_id,job_id,level,message) VALUES(current_tenant(),$1,'error',$2)",
        )
        .bind(job_id)
        .bind(format!("执行失败：{error}"))
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(updated > 0)
}

/// Resolve deployment variables only after a valid lease. Values stay in the
/// runner's memory and are never written back to the durable job payload.
pub async fn inject_deployment_secrets(
    pool: &PgPool,
    tenant: Uuid,
    git_root: &std::path::Path,
    runner_id: Uuid,
    adapter: &str,
    job: &mut LeasedJob,
) -> Result<(), String> {
    if job.kind != "deployment" {
        return Ok(());
    }
    if adapter != "docker" {
        return Err("包含环境变量的部署目前仅支持 Docker 执行适配器".to_owned());
    }
    let deployment_id = job
        .payload
        .get("deployment_id")
        .and_then(Value::as_str)
        .and_then(|value| Uuid::parse_str(value).ok())
        .ok_or_else(|| "部署任务缺少目标标识".to_owned())?;
    let key = crate::modules::deploy::secret_key_at(git_root)
        .map_err(|_| "无法读取部署环境密钥".to_owned())?;
    let mut tx = pool.begin().await.map_err(|error| error.to_string())?;
    set_tenant(&mut tx, tenant)
        .await
        .map_err(|error| error.to_string())?;
    let variables: Vec<(String, String)> = sqlx::query_as(
        "SELECT v.key,
           CASE WHEN v.secret THEN pgp_sym_decrypt(v.encrypted_value,$5) ELSE v.value END
         FROM jobs j
         JOIN deployments d ON d.tenant_id=j.tenant_id AND d.execution_job_id=j.id
           AND d.execution_attempt=j.attempts AND d.status='running'
         JOIN environment_variables v ON v.tenant_id=d.tenant_id AND v.environment_id=d.environment_id
         WHERE j.tenant_id=current_tenant() AND j.id=$1 AND j.lease_token=$2
           AND j.runner_id=$3 AND j.status IN ('leased','running')
           AND d.id=$4
         ORDER BY v.key",
    )
    .bind(job.id)
    .bind(job.lease_token)
    .bind(runner_id)
    .bind(deployment_id)
    .bind(key)
    .fetch_all(&mut *tx)
    .await
    .map_err(|error| error.to_string())?;
    tx.commit().await.map_err(|error| error.to_string())?;
    let payload = job
        .payload
        .as_object_mut()
        .ok_or_else(|| "部署任务载荷必须是 JSON 对象".to_owned())?;
    let env = payload
        .entry("env")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or_else(|| "部署环境变量格式无效".to_owned())?;
    for (key, value) in variables {
        env.insert(key, Value::String(value));
    }
    Ok(())
}

pub fn simulate(job: &LeasedJob) -> Result<Value, String> {
    if job
        .payload
        .get("fail")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return Err("模拟执行失败".to_owned());
    }
    Ok(job.payload.get("result").cloned().unwrap_or_else(|| {
        json!({
            "simulated":true,
            "kind":job.kind,
            "payload":job.payload
        })
    }))
}

fn attest_receipt(
    runner_id: Uuid,
    job_id: Uuid,
    attempt: i32,
    payload: &Value,
    mut result: Value,
) -> Result<Value, String> {
    let object = result
        .as_object_mut()
        .ok_or_else(|| "执行结果必须是 JSON 对象".to_owned())?;
    if object
        .get("adapter")
        .and_then(Value::as_str)
        .is_none_or(|adapter| adapter.trim().is_empty() || adapter == "simulate")
    {
        return Err("执行结果缺少真实适配器身份".to_owned());
    }
    if object.get("exit_code").and_then(Value::as_i64).is_none() {
        return Err("执行结果缺少退出码".to_owned());
    }
    object.insert("runner_id".into(), json!(runner_id));
    object.insert("job_id".into(), json!(job_id));
    object.insert("attempt".into(), json!(attempt));
    for key in [
        "deployment_id",
        "deployment_attempt",
        "environment_sequence",
        "commit_oid",
        "pipeline_job_id",
        "pipeline_run_id",
    ] {
        if let Some(value) = payload.get(key) {
            object.insert(key.to_owned(), value.clone());
        }
    }
    Ok(result)
}

/// Bind a real adapter result to the leased job, runner, attempt and immutable
/// business target. Simulated receipts intentionally never pass through here.
pub fn attest_result(job: &LeasedJob, runner_id: Uuid, result: Value) -> Result<Value, String> {
    attest_receipt(runner_id, job.id, job.attempt, &job.payload, result)
}

fn job_command(payload: &Value) -> Vec<String> {
    if let Some(Value::Array(items)) = payload.get("command") {
        return items
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
    }
    if let Some(shell) = payload
        .get("shell")
        .and_then(Value::as_str)
        .or_else(|| payload.get("cmd").and_then(Value::as_str))
    {
        return vec!["sh".into(), "-c".into(), shell.to_owned()];
    }
    vec!["true".into()]
}

fn runner_host_workspace(workspace: &str) -> String {
    let container_root =
        std::env::var("NEXORA_EXECUTION_ROOT").or_else(|_| std::env::var("NEXORA_GIT_ROOT"));
    let host_root = std::env::var("NEXORA_RUNNER_HOST_EXECUTION_ROOT")
        .or_else(|_| std::env::var("NEXORA_RUNNER_HOST_GIT_ROOT"));
    let (Ok(container_root), Ok(host_root)) = (container_root, host_root) else {
        return workspace.to_owned();
    };
    let container_root = container_root.trim_end_matches('/');
    let host_root = host_root.trim_end_matches('/');
    if container_root.is_empty() || host_root.is_empty() {
        return workspace.to_owned();
    }
    if workspace == container_root {
        return host_root.to_owned();
    }
    workspace
        .strip_prefix(&format!("{container_root}/"))
        .map(|suffix| format!("{host_root}/{suffix}"))
        .unwrap_or_else(|| workspace.to_owned())
}

fn redact_job_output(job: &LeasedJob, mut text: String) -> String {
    if job.kind != "deployment" {
        return text;
    }
    if let Some(envs) = job.payload.get("env").and_then(Value::as_object) {
        for value in envs
            .values()
            .filter_map(Value::as_str)
            .filter(|value| !value.is_empty())
        {
            text = text.replace(value, "[已脱敏]");
        }
    }
    text
}

pub async fn execute_docker(job: &LeasedJob) -> Result<Value, String> {
    let image = job
        .payload
        .get("image")
        .and_then(Value::as_str)
        .filter(|image| !image.trim().is_empty())
        .unwrap_or("alpine:latest");
    let timeout_seconds = job
        .payload
        .get("timeout_seconds")
        .and_then(Value::as_u64)
        .unwrap_or(30)
        .clamp(1, 86_400);
    let container = format!("nexora-job-{}", job.id.simple());
    let mut command = Command::new("docker");
    command
        .arg("run")
        .arg("--rm")
        .arg("--name")
        .arg(&container)
        .arg("--network")
        .arg("none")
        .arg("--cap-drop")
        .arg("ALL")
        .arg("--security-opt")
        .arg("no-new-privileges")
        .arg("--pids-limit")
        .arg("128");
    if job.quota_memory_mb > 0 {
        command
            .arg("--memory")
            .arg(format!("{}m", job.quota_memory_mb));
    }
    if job.quota_cpu > 0.0 {
        command.arg("--cpus").arg(format!("{:.2}", job.quota_cpu));
    }
    if let Some(workspace) = job
        .payload
        .get("workspace")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
    {
        let target = job
            .payload
            .get("workspace_target")
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty() && value.starts_with('/'))
            .unwrap_or("/workspace");
        let workspace = runner_host_workspace(workspace);
        command
            .arg("--volume")
            .arg(format!("{workspace}:{target}"))
            .arg("--workdir")
            .arg(target);
    }
    if let Some(envs) = job.payload.get("env").and_then(Value::as_object) {
        for (key, value) in envs {
            if let Some(value) = value.as_str() {
                command.arg("--env").arg(format!("{key}={value}"));
            }
        }
    }
    command
        .arg(image)
        .args(job_command(&job.payload))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let child = command
        .spawn()
        .map_err(|error| format!("无法启动 Docker：{error}"))?;
    let output = match tokio::time::timeout(
        Duration::from_secs(timeout_seconds),
        child.wait_with_output(),
    )
    .await
    {
        Ok(Ok(output)) => output,
        Ok(Err(error)) => return Err(format!("等待容器失败：{error}")),
        Err(_) => {
            let _ = Command::new("docker")
                .args(["rm", "-f", &container])
                .status()
                .await;
            return Err("任务执行超时".to_owned());
        }
    };
    let stdout = redact_job_output(job, String::from_utf8_lossy(&output.stdout).to_string());
    let stderr = redact_job_output(job, String::from_utf8_lossy(&output.stderr).to_string());
    let exit_code = output.status.code().unwrap_or(-1);
    if !output.status.success() {
        return Err(format!("容器退出状态 {exit_code}：{}", stderr.trim()));
    }
    Ok(json!({
        "adapter":"docker",
        "image":image,
        "stdout":stdout,
        "stderr":stderr,
        "exit_code":exit_code
    }))
}

async fn run_cli(
    binary: &str,
    args: &[String],
    timeout_seconds: u64,
) -> Result<(i32, String, String), String> {
    let mut command = Command::new(binary);
    command
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let child = command
        .spawn()
        .map_err(|error| format!("无法启动 {binary}：{error}"))?;
    match tokio::time::timeout(
        Duration::from_secs(timeout_seconds),
        child.wait_with_output(),
    )
    .await
    {
        Ok(Ok(output)) => Ok((
            output.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&output.stdout).to_string(),
            String::from_utf8_lossy(&output.stderr).to_string(),
        )),
        Ok(Err(error)) => Err(format!("{binary} 执行失败：{error}")),
        Err(_) => Err("命令执行超时".to_owned()),
    }
}

async fn delete_k8s_job(binary: &str, namespace: &str, name: &str) {
    let args = vec![
        "delete".to_owned(),
        "job".to_owned(),
        name.to_owned(),
        "-n".to_owned(),
        namespace.to_owned(),
        "--ignore-not-found".to_owned(),
    ];
    let _ = run_cli(binary, &args, 15).await;
}

pub async fn execute_k8s(job: &LeasedJob) -> Result<Value, String> {
    let namespace = job
        .payload
        .get("namespace")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .unwrap_or("default")
        .to_owned();
    let image = job
        .payload
        .get("image")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .unwrap_or("alpine:latest")
        .to_owned();
    let timeout_seconds = job
        .payload
        .get("timeout_seconds")
        .and_then(Value::as_u64)
        .unwrap_or(30)
        .clamp(1, 300);
    let name = format!("nexora-{}", job.id.simple());
    let kubectl = env::var("NEXORA_RUNNER_KUBECTL")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| "kubectl".into());
    let mut create_args = vec![
        "create".to_owned(),
        "job".to_owned(),
        name.clone(),
        "-n".to_owned(),
        namespace.clone(),
        format!("--image={image}"),
        "--".to_owned(),
    ];
    create_args.extend(job_command(&job.payload));
    let (code, _, stderr) = run_cli(&kubectl, &create_args, 15).await?;
    if code != 0 {
        return Err(format!("创建 Kubernetes Job 失败：{}", stderr.trim()));
    }
    let wait_args = vec![
        "wait".to_owned(),
        "--for=condition=complete".to_owned(),
        format!("--timeout={timeout_seconds}s"),
        format!("job/{name}"),
        "-n".to_owned(),
        namespace.clone(),
    ];
    let (code, _, stderr) = run_cli(&kubectl, &wait_args, timeout_seconds + 5).await?;
    if code != 0 {
        delete_k8s_job(&kubectl, &namespace, &name).await;
        return Err(format!("Kubernetes Job 未完成：{}", stderr.trim()));
    }
    let log_args = vec![
        "logs".to_owned(),
        format!("job/{name}"),
        "-n".to_owned(),
        namespace.clone(),
    ];
    let (code, stdout, stderr) = run_cli(&kubectl, &log_args, 30).await?;
    delete_k8s_job(&kubectl, &namespace, &name).await;
    if code != 0 {
        return Err(format!("读取 Kubernetes Job 日志失败：{}", stderr.trim()));
    }
    Ok(json!({
        "adapter":"k8s",
        "namespace":namespace,
        "job_name":name,
        "image":image,
        "logs":stdout.chars().take(20_000).collect::<String>(),
        "stderr":stderr.chars().take(2_000).collect::<String>(),
        "exit_code":0
    }))
}

fn shell_quote(value: &str) -> String {
    if !value.is_empty()
        && value
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || "_-./:@%+=,".contains(character))
    {
        value.to_owned()
    } else {
        format!("'{}'", value.replace('\'', "'\\''"))
    }
}

fn remote_command(payload: &Value) -> String {
    if let Some(shell) = payload
        .get("shell")
        .and_then(Value::as_str)
        .or_else(|| payload.get("cmd").and_then(Value::as_str))
    {
        return shell.to_owned();
    }
    if let Some(Value::Array(items)) = payload.get("command") {
        return items
            .iter()
            .filter_map(Value::as_str)
            .map(shell_quote)
            .collect::<Vec<_>>()
            .join(" ");
    }
    "true".into()
}

pub async fn execute_vm(job: &LeasedJob) -> Result<Value, String> {
    let host = job
        .payload
        .get("host")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or("虚拟机任务缺少 host")?;
    if host.starts_with('-') || host.chars().any(char::is_whitespace) {
        return Err("虚拟机地址无效".to_owned());
    }
    let user = job
        .payload
        .get("user")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            env::var("NEXORA_RUNNER_SSH_USER")
                .ok()
                .filter(|value| !value.trim().is_empty())
        });
    let target = match user {
        Some(user) => {
            if user.starts_with('-') || user.chars().any(char::is_whitespace) || user.contains('@')
            {
                return Err("虚拟机用户无效".to_owned());
            }
            format!("{user}@{host}")
        }
        None => host.to_owned(),
    };
    let port = job
        .payload
        .get("port")
        .and_then(Value::as_u64)
        .unwrap_or(22);
    if !(1..=65535).contains(&port) {
        return Err("虚拟机端口无效".to_owned());
    }
    let timeout_seconds = job
        .payload
        .get("timeout_seconds")
        .and_then(Value::as_u64)
        .unwrap_or(30)
        .clamp(1, 300);
    let ssh = env::var("NEXORA_RUNNER_SSH")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| "ssh".into());
    let mut args = vec![
        "-o".to_owned(),
        "BatchMode=yes".to_owned(),
        "-o".to_owned(),
        "StrictHostKeyChecking=accept-new".to_owned(),
        "-o".to_owned(),
        "ConnectTimeout=10".to_owned(),
        "-p".to_owned(),
        port.to_string(),
    ];
    if let Some(identity) = job
        .payload
        .get("identity_file")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
    {
        args.push("-i".into());
        args.push(identity.to_owned());
    }
    args.push(target.clone());
    args.push(remote_command(&job.payload));
    let (code, stdout, stderr) = run_cli(&ssh, &args, timeout_seconds + 5).await?;
    if code != 0 {
        return Err(format!("虚拟机命令退出状态 {code}：{}", stderr.trim()));
    }
    Ok(json!({
        "adapter":"vm",
        "host":target,
        "port":port,
        "stdout":stdout.chars().take(20_000).collect::<String>(),
        "stderr":stderr.chars().take(2_000).collect::<String>(),
        "exit_code":0
    }))
}

/// Lease and simulate one queued job. A real deployment replaces the simulated
/// section with the Docker/Kubernetes/VM adapter and the same lease/receipt rules.
pub async fn tick(
    pool: &PgPool,
    tenant: Uuid,
    runner_id: Uuid,
) -> Result<Option<Uuid>, sqlx::Error> {
    let Some(job) = lease_next(pool, tenant, runner_id, true).await? else {
        return Ok(None);
    };
    match simulate(&job) {
        Ok(result) => {
            // Simulation is restricted at lease time to generic jobs. It cannot
            // issue production receipts or consume deployment and CI jobs.
            let mut tx = pool.begin().await?;
            set_tenant(&mut tx, tenant).await?;
            if jobs::complete(&mut tx, job.id, runner_id, job.lease_token, &result, None)
                .await?
                .is_some()
            {
                sqlx::query("INSERT INTO job_logs(tenant_id,job_id,message) VALUES(current_tenant(),$1,'模拟执行节点回传结果')")
                    .bind(job.id).execute(&mut *tx).await?;
            }
            tx.commit().await?;
        }
        Err(error) => {
            fail(pool, tenant, runner_id, job.id, job.lease_token, &error).await?;
        }
    }
    Ok(Some(job.id))
}
