use super::repository::{field_error, load_repo, repo_not_found, safe_path};
use super::*;
use crate::git;
use axum::body::Body;
use axum::extract::{Query, State};
use axum::http::header;
use axum::response::Response;
use chrono::{DateTime, Datelike, Timelike, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::{FromRow, PgPool};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path as FsPath, PathBuf};
use std::process::Stdio;
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use utoipa::IntoParams;

pub fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(pipelines))
        .routes(routes!(pipeline_versions, pipeline_save))
        .routes(routes!(pipeline_validate))
        .routes(routes!(pipeline_runs, pipeline_run_create))
        .routes(routes!(pipeline_run_get))
        .routes(routes!(pipeline_run_cancel))
        .routes(routes!(pipeline_run_retry))
        .routes(routes!(pipeline_run_logs))
        .routes(routes!(pipeline_artifact_download))
}

#[derive(Deserialize, Serialize, Clone, Default)]
struct BranchTrigger {
    #[serde(default)]
    branches: Vec<String>,
    #[serde(default)]
    paths: Vec<String>,
}

#[derive(Deserialize, Serialize, Clone, Default)]
struct TagTrigger {
    #[serde(default)]
    tags: Vec<String>,
}

#[derive(Deserialize, Serialize, Clone, Default)]
struct ScheduleTrigger {
    cron: String,
}

#[derive(Deserialize, Serialize, Clone, Default)]
struct Triggers {
    #[serde(default)]
    push: Option<BranchTrigger>,
    #[serde(default)]
    pull_request: Option<BranchTrigger>,
    #[serde(default)]
    tag: Option<TagTrigger>,
    #[serde(default)]
    manual: Option<bool>,
    #[serde(default)]
    schedule: Option<Vec<ScheduleTrigger>>,
}

#[derive(Deserialize, Serialize, Clone, Default)]
struct StepDoc {
    #[serde(default)]
    run: String,
}

#[derive(Deserialize, Serialize, Clone, Default)]
struct CacheDoc {
    #[serde(default)]
    key: String,
    #[serde(default)]
    paths: Vec<String>,
}

#[derive(Deserialize, Serialize, Clone, Default)]
struct ResourceDoc {
    #[serde(default)]
    cpu: Option<f64>,
    #[serde(default)]
    memory_mb: Option<i32>,
}

#[derive(Deserialize, Serialize, Clone, Default)]
struct JobDoc {
    #[serde(default)]
    needs: Vec<String>,
    #[serde(default)]
    image: Option<String>,
    #[serde(default, alias = "script")]
    run: Option<String>,
    #[serde(default)]
    steps: Vec<StepDoc>,
    #[serde(default)]
    matrix: BTreeMap<String, Vec<serde_json::Value>>,
    #[serde(default)]
    timeout_seconds: Option<i32>,
    #[serde(default)]
    retries: Option<i32>,
    #[serde(default)]
    allow_failure: bool,
    #[serde(default)]
    artifacts: Vec<String>,
    #[serde(default, alias = "test_reports")]
    reports: Vec<String>,
    #[serde(default)]
    cache: Option<CacheDoc>,
    #[serde(default)]
    resources: Option<ResourceDoc>,
    #[serde(default)]
    pool: Option<String>,
}

#[derive(Deserialize, Serialize, Clone, Default)]
struct PipelineDoc {
    #[serde(default)]
    name: Option<String>,
    #[serde(default, rename = "on", alias = "triggers")]
    trigger: Triggers,
    #[serde(default)]
    jobs: BTreeMap<String, JobDoc>,
    #[serde(default)]
    variables: BTreeMap<String, String>,
    #[serde(default)]
    concurrency: Option<i32>,
}

#[derive(Clone)]
struct ExpandedJob {
    name: String,
    needs: Vec<String>,
    matrix: Value,
    commands: Vec<String>,
    image: String,
    timeout_seconds: i32,
    max_retries: i32,
    allow_failure: bool,
    artifacts: Vec<String>,
    reports: Vec<String>,
    cache: Option<CacheDoc>,
    resources: Option<ResourceDoc>,
    pool: Option<String>,
}

fn matrix_text(value: &Value) -> String {
    match value {
        Value::String(value) => value.clone(),
        other => other.to_string(),
    }
}

fn job_commands(job: &JobDoc) -> Vec<String> {
    let mut commands: Vec<String> = job
        .steps
        .iter()
        .map(|step| step.run.trim().to_owned())
        .filter(|command| !command.is_empty())
        .collect();
    if commands.is_empty()
        && let Some(command) = job
            .run
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
    {
        commands.push(command.to_owned());
    }
    commands
}

fn expand_jobs(doc: &PipelineDoc) -> std::result::Result<Vec<ExpandedJob>, String> {
    let mut by_base: BTreeMap<String, Vec<(String, Value, Vec<String>)>> = BTreeMap::new();
    for (base, job) in &doc.jobs {
        let commands = job_commands(job);
        if commands.is_empty() {
            return Err(format!("任务 {base} 缺少执行命令"));
        }
        let mut variants: Vec<(String, Value, Vec<String>)> = Vec::new();
        if job.matrix.is_empty() {
            variants.push((base.clone(), json!({}), commands));
        } else {
            let keys: Vec<&String> = job.matrix.keys().collect();
            let mut combinations: Vec<BTreeMap<String, String>> = vec![BTreeMap::new()];
            for key in keys {
                let Some(values) = job.matrix.get(key) else {
                    continue;
                };
                let mut next = Vec::new();
                for combination in &combinations {
                    for value in values {
                        let mut entry = combination.clone();
                        entry.insert(key.clone(), matrix_text(value));
                        next.push(entry);
                    }
                }
                combinations = next;
                if combinations.len() > 500 {
                    return Err(format!("任务 {base} 的矩阵组合过多"));
                }
            }
            for combination in combinations {
                let label = combination
                    .iter()
                    .map(|(key, value)| format!("{key}={value}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                let name = format!("{base} ({label})");
                if name.chars().count() > 200 {
                    return Err(format!("任务 {base} 的矩阵名称过长"));
                }
                let matrix: Value = combination
                    .into_iter()
                    .map(|(key, value)| (key, Value::String(value)))
                    .collect();
                variants.push((name, matrix, commands.clone()));
            }
        }
        by_base.insert(base.clone(), variants);
    }
    let mut expanded = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (base, job) in &doc.jobs {
        let Some(variants) = by_base.get(base) else {
            continue;
        };
        let mut needs = Vec::new();
        for need in &job.needs {
            if let Some(instances) = by_base.get(need) {
                for (name, _, _) in instances {
                    if !needs.contains(name) {
                        needs.push(name.clone());
                    }
                }
            } else {
                needs.push(need.clone());
            }
        }
        for (name, matrix, commands) in variants {
            if !seen.insert(name.clone()) {
                return Err(format!("任务名称重复：{name}"));
            }
            expanded.push(ExpandedJob {
                name: name.clone(),
                needs: needs.iter().filter(|need| *need != name).cloned().collect(),
                matrix: matrix.clone(),
                commands: commands.clone(),
                image: job.image.clone().unwrap_or_default(),
                timeout_seconds: job.timeout_seconds.unwrap_or(300).clamp(1, 86_400),
                max_retries: job.retries.unwrap_or(0).clamp(0, 5),
                allow_failure: job.allow_failure,
                artifacts: job.artifacts.clone(),
                reports: job.reports.clone(),
                cache: job.cache.clone(),
                resources: job.resources.clone(),
                pool: job.pool.clone(),
            });
        }
    }
    Ok(expanded)
}

fn validate_acyclic(
    jobs: &BTreeMap<String, JobDoc>,
    state: &mut HashMap<String, u8>,
) -> std::result::Result<(), String> {
    for name in jobs.keys() {
        visit_job(name, jobs, state)?;
    }
    Ok(())
}

fn visit_job(
    name: &str,
    jobs: &BTreeMap<String, JobDoc>,
    state: &mut HashMap<String, u8>,
) -> std::result::Result<(), String> {
    if state.get(name) == Some(&1) {
        return Err(format!("任务依赖存在循环：{name}"));
    }
    if state.get(name) == Some(&2) {
        return Ok(());
    }
    state.insert(name.to_owned(), 1);
    if let Some(job) = jobs.get(name) {
        for need in &job.needs {
            if !jobs.contains_key(need) {
                return Err(format!("任务 {name} 依赖不存在的任务 {need}"));
            }
            if need == name {
                return Err(format!("任务 {name} 不能依赖自身"));
            }
            visit_job(need, jobs, state)?;
        }
    }
    state.insert(name.to_owned(), 2);
    Ok(())
}

fn validate_patterns(patterns: &[String], label: &str) -> std::result::Result<(), String> {
    if patterns.len() > 100 {
        return Err(format!("{label} 过滤条件过多"));
    }
    for pattern in patterns {
        if pattern.trim().is_empty()
            || pattern.chars().count() > 200
            || pattern.chars().any(char::is_control)
        {
            return Err(format!("{label} 过滤条件不合法"));
        }
    }
    Ok(())
}

fn parse_pipeline_yaml(yaml: &str) -> std::result::Result<PipelineDoc, String> {
    if yaml.trim().is_empty() || yaml.chars().count() > 200_000 {
        return Err("流水线 YAML 不能为空或过长".to_owned());
    }
    let doc: PipelineDoc =
        serde_yaml::from_str(yaml).map_err(|error| format!("YAML 无法解析：{error}"))?;
    if doc.jobs.is_empty() || doc.jobs.len() > 100 {
        return Err("流水线应包含 1 到 100 个任务".to_owned());
    }
    for (name, job) in &doc.jobs {
        if name.trim().is_empty() || name.chars().count() > 80 || name.chars().any(char::is_control)
        {
            return Err("任务名称应为 1 到 80 个字符".to_owned());
        }
        let commands = job_commands(job);
        if commands.is_empty() {
            return Err(format!("任务 {name} 缺少执行命令"));
        }
        if commands.len() > 100
            || commands
                .iter()
                .any(|command| command.chars().count() > 20_000)
        {
            return Err(format!("任务 {name} 的步骤过多或过长"));
        }
        if let Some(image) = job.image.as_deref() {
            if image.chars().count() > 200 {
                return Err(format!("任务 {name} 的镜像名称过长"));
            }
            if image.trim().is_empty()
                || image.starts_with('-')
                || image.chars().any(|c| c.is_whitespace() || c == '\0')
            {
                return Err(format!("任务 {name} 的镜像名称不合法"));
            }
        }
        if job
            .timeout_seconds
            .is_some_and(|value| !(1..=86_400).contains(&value))
        {
            return Err(format!("任务 {name} 的超时时间应在 1 到 86400 秒之间"));
        }
        if job.retries.is_some_and(|value| !(0..=5).contains(&value)) {
            return Err(format!("任务 {name} 的重试次数应在 0 到 5 之间"));
        }
        if job.artifacts.len() > 20
            || job
                .artifacts
                .iter()
                .any(|path| path.trim().is_empty() || path.chars().count() > 300)
        {
            return Err(format!("任务 {name} 的制品路径不合法"));
        }
        if job.reports.len() > 20
            || job.reports.iter().any(|path| {
                let path = path.trim();
                path.is_empty() || path.chars().count() > 300 || !safe_path(path)
            })
        {
            return Err(format!("任务 {name} 的测试报告路径不合法"));
        }
        if let Some(cache) = &job.cache {
            let key = cache.key.trim();
            if key.is_empty()
                || key.chars().count() > 200
                || key.chars().any(char::is_control)
                || cache.paths.is_empty()
                || cache.paths.len() > 20
                || cache.paths.iter().any(|path| {
                    let path = path.trim();
                    path.is_empty() || path.chars().count() > 300 || !safe_path(path)
                })
            {
                return Err(format!("任务 {name} 的缓存配置不合法"));
            }
        }
        if let Some(resources) = &job.resources {
            if resources.cpu.is_none() && resources.memory_mb.is_none() {
                return Err(format!("任务 {name} 的资源声明不能为空"));
            }
            if resources
                .cpu
                .is_some_and(|value| !value.is_finite() || !(0.1..=64.0).contains(&value))
            {
                return Err(format!("任务 {name} 的 CPU 资源应在 0.1 到 64 之间"));
            }
            if resources
                .memory_mb
                .is_some_and(|value| !(32..=262_144).contains(&value))
            {
                return Err(format!("任务 {name} 的内存资源应在 32 到 262144 MB 之间"));
            }
        }
        if let Some(pool) = &job.pool {
            let pool = pool.trim();
            if pool.is_empty() || pool.chars().count() > 100 || pool.chars().any(char::is_control) {
                return Err(format!("任务 {name} 的资源池名称不合法"));
            }
        }
        for key in job.matrix.keys() {
            if key.trim().is_empty() || key.chars().count() > 40 {
                return Err(format!("任务 {name} 的矩阵键不合法"));
            }
        }
        if job
            .matrix
            .values()
            .any(|values| values.is_empty() || values.len() > 100)
        {
            return Err(format!("任务 {name} 的矩阵取值不合法"));
        }
    }
    let mut state = HashMap::new();
    validate_acyclic(&doc.jobs, &mut state)?;
    if let Some(push) = &doc.trigger.push {
        validate_patterns(&push.branches, "推送分支")?;
        validate_patterns(&push.paths, "推送路径")?;
    }
    if let Some(pr) = &doc.trigger.pull_request {
        validate_patterns(&pr.branches, "合并请求分支")?;
        validate_patterns(&pr.paths, "合并请求路径")?;
    }
    if let Some(tag) = &doc.trigger.tag {
        validate_patterns(&tag.tags, "标签")?;
    }
    if let Some(schedules) = &doc.trigger.schedule
        && (schedules.len() > 20
            || schedules
                .iter()
                .any(|item| item.cron.trim().is_empty() || item.cron.chars().count() > 100))
    {
        return Err("定时表达式不合法".to_owned());
    }
    if doc
        .concurrency
        .is_some_and(|value| !(0..=1000).contains(&value))
    {
        return Err("流水线并发上限应在 0 到 1000 之间（0 表示不限制）".to_owned());
    }
    let expanded = expand_jobs(&doc)?;
    if expanded.len() > 500 {
        return Err("展开后的任务数量不能超过 500".to_owned());
    }
    Ok(doc)
}

fn doc_json(doc: &PipelineDoc) -> Value {
    serde_json::to_value(doc).unwrap_or(Value::Null)
}

fn doc_from_json(value: &Value) -> std::result::Result<PipelineDoc, String> {
    serde_json::from_value(value.clone()).map_err(|error| error.to_string())
}

fn valid_pipeline_name(name: &str) -> bool {
    !name.is_empty()
        && name.chars().count() <= 80
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

fn pattern_matches(patterns: &[String], value: &str) -> bool {
    patterns.is_empty()
        || patterns
            .iter()
            .any(|pattern| git::glob_match(pattern, value))
}

fn paths_match(patterns: &[String], paths: &[String]) -> bool {
    if patterns.is_empty() {
        return true;
    }
    paths.iter().any(|path| {
        patterns.iter().any(|pattern| {
            git::glob_match(pattern, path)
                || path.starts_with(&format!("{}/", pattern.trim_end_matches('/')))
        })
    })
}

async fn changed_paths(dir: &FsPath, old_oid: &str, new_oid: &str) -> Vec<String> {
    let text = if old_oid == git::ZERO_OID {
        git::git_text(dir, &["ls-tree", "-r", "--name-only", new_oid]).await
    } else {
        git::git_text(dir, &["diff", "--name-only", old_oid, new_oid]).await
    };
    match text {
        Ok(text) => text
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(ToOwned::to_owned)
            .collect(),
        Err(_) => Vec::new(),
    }
}

#[derive(FromRow)]
struct DefinitionRow {
    id: Uuid,
    name: String,
    version: i32,
    yaml: String,
    parsed: Value,
    enabled: bool,
    created_at: DateTime<Utc>,
}

async fn latest_definitions(tx: &mut Tx, repo_id: Uuid) -> Result<Vec<DefinitionRow>> {
    Ok(sqlx::query_as(
        "SELECT DISTINCT ON (name) id,name,version,yaml,parsed,enabled,created_at
         FROM pipeline_definitions
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND enabled
         ORDER BY name,version DESC",
    )
    .bind(repo_id)
    .fetch_all(&mut **tx)
    .await?)
}

#[allow(clippy::too_many_arguments)]
async fn create_run(
    tx: &mut Tx,
    repo_id: Uuid,
    definition: &DefinitionRow,
    trigger_kind: &str,
    reference: &str,
    branch: &str,
    tag: &str,
    commit_oid: &str,
    base_oid: Option<&str>,
    pull_request_id: Option<Uuid>,
    event_key: Option<&str>,
    actor: Uuid,
) -> Result<Option<Uuid>> {
    if let Some(key) = event_key {
        let exists: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM pipeline_runs
             WHERE tenant_id=current_tenant() AND repository_id=$1 AND event_key=$2",
        )
        .bind(repo_id)
        .bind(key)
        .fetch_optional(&mut **tx)
        .await?;
        if exists.is_some() {
            return Ok(None);
        }
    }
    let doc = doc_from_json(&definition.parsed).map_err(|_| {
        Error::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "流水线定义无法解析",
        )
    })?;
    let expanded = expand_jobs(&doc).map_err(|_| {
        Error::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "流水线任务无法展开",
        )
    })?;
    let run_number: i32 = sqlx::query_scalar(
        "SELECT COALESCE(max(run_number),0)+1 FROM pipeline_runs
         WHERE tenant_id=current_tenant() AND repository_id=$1",
    )
    .bind(repo_id)
    .fetch_one(&mut **tx)
    .await?;
    let run_id: Uuid = sqlx::query_scalar(
        "INSERT INTO pipeline_runs(tenant_id,repository_id,pipeline_name,definition_id,
           definition_version,run_number,trigger_kind,ref,branch,tag,commit_oid,base_oid,
           pull_request_id,event_key,status,yaml,created_by)
         VALUES(current_tenant(),$1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,'queued',$14,$15)
         RETURNING id",
    )
    .bind(repo_id)
    .bind(&definition.name)
    .bind(definition.id)
    .bind(definition.version)
    .bind(run_number)
    .bind(trigger_kind)
    .bind(reference)
    .bind(branch)
    .bind(tag)
    .bind(commit_oid)
    .bind(base_oid)
    .bind(pull_request_id)
    .bind(event_key)
    .bind(&definition.yaml)
    .bind(actor)
    .fetch_one(&mut **tx)
    .await?;
    for job in expanded {
        let pool = if let Some(pool_ref) = job.pool.as_deref() {
            let Some(pool) = sqlx::query_as::<_, (Uuid, f64, i32)>(
                "SELECT id,quota_cpu::float8,quota_memory_mb FROM resource_pools
                 WHERE tenant_id=current_tenant() AND active
                   AND (name=$1 OR id::text=$1)",
            )
            .bind(pool_ref.trim())
            .fetch_optional(&mut **tx)
            .await?
            else {
                return Err(field_error("pool", "资源池不存在或未启用"));
            };
            Some(pool)
        } else if !job.image.trim().is_empty() {
            let mut pool = sqlx::query_as::<_, (Uuid, f64, i32)>(
                "SELECT id,quota_cpu::float8,quota_memory_mb FROM resource_pools
                 WHERE tenant_id=current_tenant() AND active AND kind='docker'
                 ORDER BY created_at,id LIMIT 1",
            )
            .fetch_optional(&mut **tx)
            .await?;
            if pool.is_none() {
                sqlx::query(
                    "INSERT INTO resource_pools(tenant_id,name,description,kind,
                       quota_cpu,quota_memory_mb,quota_disk_mb,max_concurrent,active)
                     VALUES(current_tenant(),'default','自动创建的 Docker 执行池','docker',
                       0,0,0,1,true)
                     ON CONFLICT(tenant_id,name) DO NOTHING",
                )
                .execute(&mut **tx)
                .await?;
                pool = sqlx::query_as::<_, (Uuid, f64, i32)>(
                    "SELECT id,quota_cpu::float8,quota_memory_mb FROM resource_pools
                     WHERE tenant_id=current_tenant() AND active AND kind='docker'
                       AND name='default'",
                )
                .fetch_optional(&mut **tx)
                .await?;
            }
            let Some(pool) = pool else {
                return Err(field_error(
                    "pool",
                    "没有启用的 Docker 资源池，请启用默认资源池或指定可用的资源池",
                ));
            };
            Some(pool)
        } else {
            None
        };
        let resources = if job.resources.is_some() {
            job.resources.clone()
        } else if let Some((_, cpu, memory)) = pool {
            if cpu > 0.0 || memory > 0 {
                Some(ResourceDoc {
                    cpu: (cpu > 0.0).then_some(cpu),
                    memory_mb: (memory > 0).then_some(memory),
                })
            } else {
                None
            }
        } else {
            None
        };
        sqlx::query(
            "INSERT INTO pipeline_jobs(tenant_id,repository_id,run_id,name,needs,matrix,
               image,commands,timeout_seconds,max_retries,allow_failure,artifacts,reports,cache,
               resources,pool_id)
             VALUES(current_tenant(),$1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15)",
        )
        .bind(repo_id)
        .bind(run_id)
        .bind(&job.name)
        .bind(&job.needs)
        .bind(&job.matrix)
        .bind(&job.image)
        .bind(serde_json::to_value(&job.commands).unwrap_or(Value::Null))
        .bind(job.timeout_seconds)
        .bind(job.max_retries)
        .bind(job.allow_failure)
        .bind(serde_json::to_value(&job.artifacts).unwrap_or(Value::Null))
        .bind(serde_json::to_value(&job.reports).unwrap_or(Value::Null))
        .bind(serde_json::to_value(&job.cache).unwrap_or(Value::Null))
        .bind(serde_json::to_value(&resources).unwrap_or(Value::Null))
        .bind(pool.map(|(id, _, _)| id))
        .execute(&mut **tx)
        .await?;
    }
    Ok(Some(run_id))
}

#[derive(Serialize, ToSchema, FromRow)]
struct PipelineDefinitionView {
    id: Uuid,
    name: String,
    version: i32,
    yaml: String,
    enabled: bool,
    created_at: DateTime<Utc>,
}

#[derive(Serialize, ToSchema)]
struct PreviewJob {
    name: String,
    needs: Vec<String>,
    commands: Vec<String>,
    image: String,
    matrix: Value,
    timeout_seconds: i32,
    max_retries: i32,
    allow_failure: bool,
    artifacts: Vec<String>,
}

#[derive(Serialize, ToSchema)]
struct PipelinePreview {
    name: Option<String>,
    manual: bool,
    push_branches: Vec<String>,
    pull_request_branches: Vec<String>,
    tags: Vec<String>,
    schedules: Vec<String>,
    jobs: Vec<PreviewJob>,
}

fn preview(doc: &PipelineDoc) -> std::result::Result<PipelinePreview, String> {
    let expanded = expand_jobs(doc)?;
    Ok(PipelinePreview {
        name: doc.name.clone(),
        manual: doc.trigger.manual.unwrap_or(true),
        push_branches: doc
            .trigger
            .push
            .as_ref()
            .map(|value| value.branches.clone())
            .unwrap_or_default(),
        pull_request_branches: doc
            .trigger
            .pull_request
            .as_ref()
            .map(|value| value.branches.clone())
            .unwrap_or_default(),
        tags: doc
            .trigger
            .tag
            .as_ref()
            .map(|value| value.tags.clone())
            .unwrap_or_default(),
        schedules: doc
            .trigger
            .schedule
            .as_ref()
            .map(|items| items.iter().map(|item| item.cron.clone()).collect())
            .unwrap_or_default(),
        jobs: expanded
            .into_iter()
            .map(|job| PreviewJob {
                name: job.name,
                needs: job.needs,
                commands: job.commands,
                image: job.image,
                matrix: job.matrix,
                timeout_seconds: job.timeout_seconds,
                max_retries: job.max_retries,
                allow_failure: job.allow_failure,
                artifacts: job.artifacts,
            })
            .collect(),
    })
}

#[utoipa::path(get,path="/repositories/{id}/pipelines",responses((status=200,body=[PipelineDefinitionView]),(status=403),(status=404)))]
async fn pipelines(a: Auth, Path(id): Path<Uuid>) -> Result<Json<Vec<PipelineDefinitionView>>> {
    let mut tx = a.tx;
    let access = load_repo(&mut tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    let rows: Vec<DefinitionRow> = sqlx::query_as(
        "SELECT DISTINCT ON (name) id,name,version,yaml,parsed,enabled,created_at
         FROM pipeline_definitions
         WHERE tenant_id=current_tenant() AND repository_id=$1
         ORDER BY name,version DESC",
    )
    .bind(id)
    .fetch_all(&mut *tx)
    .await?;
    Ok(Json(
        rows.into_iter()
            .map(|row| PipelineDefinitionView {
                id: row.id,
                name: row.name,
                version: row.version,
                yaml: row.yaml,
                enabled: row.enabled,
                created_at: row.created_at,
            })
            .collect(),
    ))
}

#[utoipa::path(get,path="/repositories/{id}/pipelines/{name}",responses((status=200,body=[PipelineDefinitionView]),(status=403),(status=404)))]
async fn pipeline_versions(
    a: Auth,
    Path((id, name)): Path<(Uuid, String)>,
) -> Result<Json<Vec<PipelineDefinitionView>>> {
    let mut tx = a.tx;
    let access = load_repo(&mut tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    let rows: Vec<DefinitionRow> = sqlx::query_as(
        "SELECT id,name,version,yaml,parsed,enabled,created_at
         FROM pipeline_definitions
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND name=$2
         ORDER BY version DESC",
    )
    .bind(id)
    .bind(&name)
    .fetch_all(&mut *tx)
    .await?;
    if rows.is_empty() {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "流水线不存在",
        ));
    }
    Ok(Json(
        rows.into_iter()
            .map(|row| PipelineDefinitionView {
                id: row.id,
                name: row.name,
                version: row.version,
                yaml: row.yaml,
                enabled: row.enabled,
                created_at: row.created_at,
            })
            .collect(),
    ))
}

#[derive(Deserialize, ToSchema)]
struct PipelineInput {
    yaml: String,
}

#[derive(Serialize, ToSchema)]
struct PipelineSaved {
    request_id: Uuid,
    pipeline_id: Uuid,
    name: String,
    version: i32,
}

#[utoipa::path(put,path="/repositories/{id}/pipelines/{name}",request_body=PipelineInput,responses((status=200,body=PipelineSaved),(status=403),(status=404),(status=422)))]
async fn pipeline_save(
    mut a: Auth,
    Path((id, name)): Path<(Uuid, String)>,
    Json(input): Json<PipelineInput>,
) -> Result<Json<PipelineSaved>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("maintainer")?;
    if access.row.archived {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "仓库已归档，停止写入",
        ));
    }
    if !valid_pipeline_name(&name) {
        return Err(field_error(
            "name",
            "流水线名称只能包含字母、数字、短横线、下划线和点",
        ));
    }
    let doc = parse_pipeline_yaml(&input.yaml).map_err(|message| field_error("yaml", &message))?;
    let version: i32 = sqlx::query_scalar(
        "SELECT COALESCE(max(version),0)+1 FROM pipeline_definitions
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND name=$2",
    )
    .bind(id)
    .bind(&name)
    .fetch_one(&mut *a.tx)
    .await?;
    let pipeline_id: Uuid = sqlx::query_scalar(
        "INSERT INTO pipeline_definitions(tenant_id,repository_id,name,version,yaml,parsed,created_by)
         VALUES(current_tenant(),$1,$2,$3,$4,$5,$6) RETURNING id",
    )
    .bind(id)
    .bind(&name)
    .bind(version)
    .bind(&input.yaml)
    .bind(doc_json(&doc))
    .bind(a.member)
    .fetch_one(&mut *a.tx)
    .await?;
    let request_id = a
        .finish_id("repository.pipeline.save", format!("{id} {name}"))
        .await?;
    Ok(Json(PipelineSaved {
        request_id,
        pipeline_id,
        name,
        version,
    }))
}

#[utoipa::path(post,path="/repositories/{id}/pipeline-validate",request_body=PipelineInput,responses((status=200,body=PipelinePreview),(status=403),(status=404),(status=422)))]
async fn pipeline_validate(
    a: Auth,
    Path(id): Path<Uuid>,
    Json(input): Json<PipelineInput>,
) -> Result<Json<PipelinePreview>> {
    let mut tx = a.tx;
    let access = load_repo(&mut tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    let doc = parse_pipeline_yaml(&input.yaml).map_err(|message| field_error("yaml", &message))?;
    let preview = preview(&doc).map_err(|message| field_error("yaml", &message))?;
    Ok(Json(preview))
}

#[derive(Deserialize, IntoParams)]
struct RunFilters {
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    branch: Option<String>,
    #[serde(default)]
    trigger: Option<String>,
    #[serde(default)]
    pipeline: Option<String>,
    #[serde(default)]
    commit_oid: Option<String>,
    #[serde(default)]
    limit: Option<i64>,
}

#[derive(Serialize, ToSchema, FromRow)]
struct RunSummary {
    id: Uuid,
    pipeline_name: String,
    definition_version: i32,
    run_number: i32,
    trigger_kind: String,
    #[serde(rename = "ref")]
    reference: String,
    branch: String,
    tag: String,
    commit_oid: String,
    base_oid: Option<String>,
    pull_request_id: Option<Uuid>,
    status: String,
    created_by: Uuid,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    started_at: Option<DateTime<Utc>>,
    finished_at: Option<DateTime<Utc>>,
}

const RUN_SELECT: &str = "SELECT id,pipeline_name,definition_version,run_number,trigger_kind,
    ref AS reference,branch,tag,commit_oid,base_oid,pull_request_id,status,created_by,created_at,
    updated_at,started_at,finished_at FROM pipeline_runs";

#[utoipa::path(get,path="/repositories/{id}/runs",params(RunFilters),responses((status=200,body=[RunSummary]),(status=403),(status=404)))]
async fn pipeline_runs(
    a: Auth,
    Path(id): Path<Uuid>,
    Query(filters): Query<RunFilters>,
) -> Result<Json<Vec<RunSummary>>> {
    let mut tx = a.tx;
    let access = load_repo(&mut tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    let limit = filters.limit.unwrap_or(100).clamp(1, 500);
    let rows: Vec<RunSummary> = sqlx::query_as(&format!(
        "{RUN_SELECT}
         WHERE tenant_id=current_tenant() AND repository_id=$1
           AND ($2::text IS NULL OR status=$2)
           AND ($3::text IS NULL OR branch=$3)
           AND ($4::text IS NULL OR trigger_kind=$4)
           AND ($5::text IS NULL OR pipeline_name=$5)
           AND ($6::text IS NULL OR commit_oid=$6)
         ORDER BY created_at DESC,id DESC LIMIT $7"
    ))
    .bind(id)
    .bind(filters.status.as_deref())
    .bind(filters.branch.as_deref())
    .bind(filters.trigger.as_deref())
    .bind(filters.pipeline.as_deref())
    .bind(filters.commit_oid.as_deref())
    .bind(limit)
    .fetch_all(&mut *tx)
    .await?;
    Ok(Json(rows))
}

#[derive(Deserialize, ToSchema)]
struct RunInput {
    #[serde(default)]
    r#ref: Option<String>,
    #[serde(default)]
    commit_oid: Option<String>,
}

#[derive(Serialize, ToSchema)]
struct RunCreated {
    request_id: Uuid,
    run_id: Uuid,
    run_number: i32,
}

#[utoipa::path(post,path="/repositories/{id}/pipelines/{name}/runs",request_body=RunInput,responses((status=200,body=RunCreated),(status=403),(status=404),(status=422)))]
async fn pipeline_run_create(
    mut a: Auth,
    State(app): State<App>,
    Path((id, name)): Path<(Uuid, String)>,
    Json(input): Json<RunInput>,
) -> Result<Json<RunCreated>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("developer")?;
    if access.row.archived {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "仓库已归档，停止写入",
        ));
    }
    let definition: Option<DefinitionRow> = sqlx::query_as(
        "SELECT id,name,version,yaml,parsed,enabled,created_at
         FROM pipeline_definitions
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND name=$2 AND enabled
         ORDER BY version DESC LIMIT 1",
    )
    .bind(id)
    .bind(&name)
    .fetch_optional(&mut *a.tx)
    .await?;
    let Some(definition) = definition else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "流水线不存在",
        ));
    };
    let doc = doc_from_json(&definition.parsed).map_err(|_| {
        Error::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "流水线定义无法解析",
        )
    })?;
    if !doc.trigger.manual.unwrap_or(true) {
        return Err(Error::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "该流水线未开启手动触发",
        ));
    }
    let dir = git::repo_git_dir(app.git_root(), access.row.tenant_id, id);
    let reference = input
        .r#ref
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(&access.row.default_branch)
        .to_owned();
    let commit_oid = if let Some(oid) = input
        .commit_oid
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        if !git::valid_oid(oid) {
            return Err(field_error("commit_oid", "提交标识不合法"));
        }
        git::resolve_commit(&dir, oid)
            .await
            .map_err(|_| field_error("commit_oid", "提交不存在"))?
    } else {
        git::resolve_commit(&dir, &reference)
            .await
            .map_err(|_| field_error("ref", "引用不存在"))?
    };
    let (branch, tag) = if let Some(value) = reference.strip_prefix("refs/heads/") {
        (value.to_owned(), String::new())
    } else if let Some(value) = reference.strip_prefix("refs/tags/") {
        (String::new(), value.to_owned())
    } else {
        (reference.clone(), String::new())
    };
    let run_id = create_run(
        &mut a.tx,
        id,
        &definition,
        "manual",
        &reference,
        &branch,
        &tag,
        &commit_oid,
        None,
        None,
        None,
        a.member,
    )
    .await?
    .ok_or_else(|| Error::new(StatusCode::CONFLICT, "conflict", "重复的流水线触发"))?;
    let run_number: i32 = sqlx::query_scalar("SELECT run_number FROM pipeline_runs WHERE id=$1")
        .bind(run_id)
        .fetch_one(&mut *a.tx)
        .await?;
    let request_id = a
        .finish_id("repository.pipeline.run", format!("{id} {run_id}"))
        .await?;
    Ok(Json(RunCreated {
        request_id,
        run_id,
        run_number,
    }))
}

#[derive(FromRow)]
struct RunRow {
    id: Uuid,
    pipeline_name: String,
    definition_version: i32,
    run_number: i32,
    trigger_kind: String,
    reference: String,
    branch: String,
    tag: String,
    commit_oid: String,
    base_oid: Option<String>,
    pull_request_id: Option<Uuid>,
    status: String,
    created_by: Uuid,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    started_at: Option<DateTime<Utc>>,
    finished_at: Option<DateTime<Utc>>,
}

#[derive(Serialize, ToSchema, FromRow)]
struct JobView {
    id: Uuid,
    name: String,
    needs: Vec<String>,
    matrix: Value,
    image: String,
    commands: Value,
    timeout_seconds: i32,
    max_retries: i32,
    allow_failure: bool,
    artifacts: Value,
    reports: Value,
    cache: Value,
    resources: Value,
    status: String,
    attempt: i32,
    started_at: Option<DateTime<Utc>>,
    finished_at: Option<DateTime<Utc>>,
}

#[derive(Serialize, ToSchema, FromRow)]
struct AttemptView {
    job_id: Uuid,
    job_name: String,
    attempt: i32,
    status: String,
    logs: String,
    result: Option<Value>,
    started_at: DateTime<Utc>,
    finished_at: Option<DateTime<Utc>>,
}

#[derive(Serialize, ToSchema, FromRow)]
struct ArtifactView {
    id: Uuid,
    run_id: Uuid,
    job_id: Uuid,
    name: String,
    path: String,
    size: i64,
    sha256: String,
    expires_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
}

#[derive(Serialize, ToSchema)]
struct RunDetail {
    id: Uuid,
    pipeline_name: String,
    definition_version: i32,
    run_number: i32,
    trigger_kind: String,
    #[serde(rename = "ref")]
    reference: String,
    branch: String,
    tag: String,
    commit_oid: String,
    base_oid: Option<String>,
    pull_request_id: Option<Uuid>,
    status: String,
    created_by: Uuid,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    started_at: Option<DateTime<Utc>>,
    finished_at: Option<DateTime<Utc>>,
    jobs: Vec<JobView>,
    attempts: Vec<AttemptView>,
    artifacts: Vec<ArtifactView>,
}

async fn load_run(tx: &mut Tx, repo_id: Uuid, run_id: Uuid) -> Result<Option<RunRow>> {
    Ok(sqlx::query_as(
        "SELECT id,pipeline_name,definition_version,run_number,trigger_kind,
           ref AS reference,branch,tag,commit_oid,base_oid,pull_request_id,status,created_by,
           created_at,updated_at,started_at,finished_at
         FROM pipeline_runs
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND id=$2",
    )
    .bind(repo_id)
    .bind(run_id)
    .fetch_optional(&mut **tx)
    .await?)
}

async fn run_detail(tx: &mut Tx, row: RunRow) -> Result<RunDetail> {
    let jobs: Vec<JobView> = sqlx::query_as(
        "SELECT id,name,needs,matrix,image,commands,timeout_seconds,max_retries,
           allow_failure,artifacts,reports,cache,resources,status,attempt,started_at,finished_at
         FROM pipeline_jobs
         WHERE tenant_id=current_tenant() AND run_id=$1
         ORDER BY created_at,id",
    )
    .bind(row.id)
    .fetch_all(&mut **tx)
    .await?;
    let attempts: Vec<AttemptView> = sqlx::query_as(
        "SELECT a.job_id,j.name job_name,a.attempt,a.status,a.logs,a.result,
           a.started_at,a.finished_at
         FROM pipeline_job_attempts a JOIN pipeline_jobs j ON j.id=a.job_id
         WHERE a.tenant_id=current_tenant() AND j.run_id=$1
         ORDER BY j.created_at,j.id,a.attempt",
    )
    .bind(row.id)
    .fetch_all(&mut **tx)
    .await?;
    let artifacts: Vec<ArtifactView> = sqlx::query_as(
        "SELECT id,run_id,job_id,name,path,size,sha256,expires_at,created_at
         FROM pipeline_artifacts
         WHERE tenant_id=current_tenant() AND run_id=$1
         ORDER BY created_at,id",
    )
    .bind(row.id)
    .fetch_all(&mut **tx)
    .await?;
    Ok(RunDetail {
        id: row.id,
        pipeline_name: row.pipeline_name,
        definition_version: row.definition_version,
        run_number: row.run_number,
        trigger_kind: row.trigger_kind,
        reference: row.reference,
        branch: row.branch,
        tag: row.tag,
        commit_oid: row.commit_oid,
        base_oid: row.base_oid,
        pull_request_id: row.pull_request_id,
        status: row.status,
        created_by: row.created_by,
        created_at: row.created_at,
        updated_at: row.updated_at,
        started_at: row.started_at,
        finished_at: row.finished_at,
        jobs,
        attempts,
        artifacts,
    })
}

#[utoipa::path(get,path="/repositories/{id}/runs/{run_id}",responses((status=200,body=RunDetail),(status=403),(status=404)))]
async fn pipeline_run_get(
    a: Auth,
    Path((id, run_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<RunDetail>> {
    let mut tx = a.tx;
    let access = load_repo(&mut tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    let row = load_run(&mut tx, id, run_id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "流水线运行不存在"))?;
    Ok(Json(run_detail(&mut tx, row).await?))
}

#[utoipa::path(post,path="/repositories/{id}/runs/{run_id}/cancel",responses((status=200,body=Change),(status=403),(status=404),(status=409)))]
async fn pipeline_run_cancel(
    mut a: Auth,
    Path((id, run_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<Change>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    let row = load_run(&mut a.tx, id, run_id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "流水线运行不存在"))?;
    if row.created_by != a.member
        && access.role.as_deref().map(git::role_rank).unwrap_or(0) < git::role_rank("maintainer")
    {
        return Err(Error::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "只有触发者或维护者可以取消流水线运行",
        ));
    }
    if !matches!(
        row.status.as_str(),
        "queued" | "in_progress" | "waiting_approval"
    ) {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "流水线运行已结束",
        ));
    }
    sqlx::query(
        "UPDATE pipeline_runs SET status='cancelled',finished_at=now(),updated_at=now()
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND id=$2",
    )
    .bind(id)
    .bind(run_id)
    .execute(&mut *a.tx)
    .await?;
    sqlx::query(
        "UPDATE pipeline_jobs SET status='cancelled',finished_at=now(),updated_at=now()
         WHERE tenant_id=current_tenant() AND run_id=$1
           AND status IN ('queued','running','waiting_approval')",
    )
    .bind(run_id)
    .execute(&mut *a.tx)
    .await?;
    sqlx::query(
        "UPDATE pipeline_job_attempts SET status='cancelled',finished_at=now()
         WHERE tenant_id=current_tenant() AND status='running'
           AND job_id IN (SELECT id FROM pipeline_jobs WHERE run_id=$1)",
    )
    .bind(run_id)
    .execute(&mut *a.tx)
    .await?;
    a.finish("repository.pipeline.cancel", format!("{id} {run_id}"))
        .await
}

#[utoipa::path(post,path="/repositories/{id}/runs/{run_id}/retry",responses((status=200,body=RunCreated),(status=403),(status=404),(status=409)))]
async fn pipeline_run_retry(
    mut a: Auth,
    Path((id, run_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<RunCreated>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("developer")?;
    let row = load_run(&mut a.tx, id, run_id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "流水线运行不存在"))?;
    if row.status == "queued" || row.status == "in_progress" {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "流水线运行尚未结束",
        ));
    }
    let definition: Option<DefinitionRow> = sqlx::query_as(
        "SELECT id,name,version,yaml,parsed,enabled,created_at
         FROM pipeline_definitions WHERE tenant_id=current_tenant() AND id=$1",
    )
    .bind(
        sqlx::query_scalar::<_, Uuid>(
            "SELECT definition_id FROM pipeline_runs
             WHERE tenant_id=current_tenant() AND repository_id=$1 AND id=$2",
        )
        .bind(id)
        .bind(run_id)
        .fetch_one(&mut *a.tx)
        .await?,
    )
    .fetch_optional(&mut *a.tx)
    .await?;
    let Some(definition) = definition else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "流水线定义不存在",
        ));
    };
    let new_run = create_run(
        &mut a.tx,
        id,
        &definition,
        "retry",
        &row.reference,
        &row.branch,
        &row.tag,
        &row.commit_oid,
        row.base_oid.as_deref(),
        row.pull_request_id,
        None,
        a.member,
    )
    .await?
    .ok_or_else(|| Error::new(StatusCode::CONFLICT, "conflict", "重复的流水线触发"))?;
    let run_number: i32 = sqlx::query_scalar("SELECT run_number FROM pipeline_runs WHERE id=$1")
        .bind(new_run)
        .fetch_one(&mut *a.tx)
        .await?;
    let request_id = a
        .finish_id("repository.pipeline.retry", format!("{id} {new_run}"))
        .await?;
    Ok(Json(RunCreated {
        request_id,
        run_id: new_run,
        run_number,
    }))
}

#[derive(Deserialize, IntoParams)]
struct LogFilters {
    #[serde(default)]
    job: Option<String>,
}

#[derive(Serialize, ToSchema, FromRow)]
struct LogEntry {
    job: String,
    attempt: i32,
    status: String,
    logs: String,
    started_at: DateTime<Utc>,
    finished_at: Option<DateTime<Utc>>,
}

#[derive(Serialize, ToSchema)]
struct RunLogs {
    run_id: Uuid,
    entries: Vec<LogEntry>,
}

#[utoipa::path(get,path="/repositories/{id}/runs/{run_id}/logs",params(LogFilters),responses((status=200,body=RunLogs),(status=403),(status=404)))]
async fn pipeline_run_logs(
    a: Auth,
    Path((id, run_id)): Path<(Uuid, Uuid)>,
    Query(filters): Query<LogFilters>,
) -> Result<Json<RunLogs>> {
    let mut tx = a.tx;
    let access = load_repo(&mut tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    let exists = load_run(&mut tx, id, run_id).await?;
    if exists.is_none() {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "流水线运行不存在",
        ));
    }
    let entries: Vec<LogEntry> = sqlx::query_as(
        "SELECT j.name job,a.attempt,a.status,a.logs,a.started_at,a.finished_at
         FROM pipeline_job_attempts a JOIN pipeline_jobs j ON j.id=a.job_id
         WHERE a.tenant_id=current_tenant() AND j.run_id=$1
           AND ($2::text IS NULL OR j.name=$2)
         ORDER BY j.created_at,j.id,a.attempt",
    )
    .bind(run_id)
    .bind(filters.job.as_deref())
    .fetch_all(&mut *tx)
    .await?;
    Ok(Json(RunLogs { run_id, entries }))
}

#[utoipa::path(get,path="/repositories/{id}/artifacts/{artifact_id}",responses((status=200),(status=403),(status=404)))]
async fn pipeline_artifact_download(
    a: Auth,
    State(app): State<App>,
    Path((id, artifact_id)): Path<(Uuid, Uuid)>,
) -> Result<Response> {
    let mut tx = a.tx;
    let access = load_repo(&mut tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    let artifact: Option<(String, String, Option<DateTime<Utc>>)> = sqlx::query_as(
        "SELECT storage_path,name,expires_at FROM pipeline_artifacts
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND id=$2",
    )
    .bind(id)
    .bind(artifact_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((storage_path, name, expires_at)) = artifact else {
        return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "制品不存在"));
    };
    if expires_at.is_some_and(|value| value <= Utc::now()) {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "制品已过保留期",
        ));
    }
    let path = app.git_root().join(&storage_path);
    let file = tokio::fs::File::open(&path)
        .await
        .map_err(|_| Error::new(StatusCode::NOT_FOUND, "not_found", "制品文件不存在"))?;
    let size = file.metadata().await.map(|meta| meta.len()).unwrap_or(0);
    let stream = futures_util::stream::unfold(file, |mut file| async move {
        let mut buffer = vec![0u8; 64 * 1024];
        match file.read(&mut buffer).await {
            Ok(0) => None,
            Ok(count) => {
                buffer.truncate(count);
                Some((Ok::<Vec<u8>, std::io::Error>(buffer), file))
            }
            Err(error) => Some((Err(error), file)),
        }
    });
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(header::CONTENT_LENGTH, size)
        .header(
            header::CONTENT_DISPOSITION,
            format!("attachment; filename=\"{}\"", name.replace('"', "")),
        )
        .body(Body::from_stream(stream))
        .map_err(|_| {
            Error::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "制品下载失败",
            )
        })
}

/// 推送成功后按定义触发流水线。
#[allow(clippy::too_many_arguments)]
pub(crate) async fn on_push(
    pool: &PgPool,
    git_root: &FsPath,
    tenant: Uuid,
    repo_id: Uuid,
    reference: &str,
    old_oid: &str,
    new_oid: &str,
    actor: Uuid,
) -> std::result::Result<(), String> {
    if new_oid == git::ZERO_OID {
        return Ok(());
    }
    let mut tx = pool.begin().await.map_err(|error| error.to_string())?;
    crate::modules::scope(&mut tx, tenant)
        .await
        .map_err(|_| "无法设置租户上下文".to_owned())?;
    crate::modules::lock(&mut tx, tenant)
        .await
        .map_err(|_| "无法获取租户锁".to_owned())?;
    let definitions = latest_definitions(&mut tx, repo_id)
        .await
        .map_err(|_| "无法读取流水线定义".to_owned())?;
    let branch = reference.strip_prefix("refs/heads/");
    let tag = reference.strip_prefix("refs/tags/");
    let dir = git::repo_git_dir(git_root, tenant, repo_id);
    let mut paths_cache: Option<Vec<String>> = None;
    for definition in definitions {
        let Ok(doc) = doc_from_json(&definition.parsed) else {
            continue;
        };
        let mut matched = false;
        if let Some(branch) = branch {
            if let Some(trigger) = &doc.trigger.push
                && pattern_matches(&trigger.branches, branch)
            {
                if trigger.paths.is_empty() {
                    matched = true;
                } else {
                    let paths = if let Some(paths) = &paths_cache {
                        paths.clone()
                    } else {
                        let paths = changed_paths(&dir, old_oid, new_oid).await;
                        paths_cache = Some(paths.clone());
                        paths
                    };
                    matched = paths_match(&trigger.paths, &paths);
                }
            }
        } else if let Some(tag) = tag
            && let Some(trigger) = &doc.trigger.tag
            && pattern_matches(&trigger.tags, tag)
        {
            matched = true;
        }
        if !matched {
            continue;
        }
        let event_key = format!("push:{reference}:{new_oid}:{}", definition.name);
        let result = create_run(
            &mut tx,
            repo_id,
            &definition,
            if tag.is_some() { "tag" } else { "push" },
            reference,
            branch.unwrap_or(""),
            tag.unwrap_or(""),
            new_oid,
            None,
            None,
            Some(&event_key),
            actor,
        )
        .await
        .map_err(|_| "无法创建流水线运行".to_owned())?;
        let _ = result;
    }
    tx.commit().await.map_err(|error| error.to_string())?;
    Ok(())
}

/// 合并请求创建或刷新后按目标分支上的定义触发合并请求流水线。
#[allow(clippy::too_many_arguments)]
pub(crate) async fn on_pull_request(
    tx: &mut Tx,
    git_root: &FsPath,
    tenant: Uuid,
    repo_id: Uuid,
    pr_id: Uuid,
    target_branch: &str,
    head_oid: &str,
    base_oid: &str,
    actor: Uuid,
) -> Result<()> {
    let definitions = latest_definitions(tx, repo_id).await?;
    let dir = git::repo_git_dir(git_root, tenant, repo_id);
    let mut paths_cache: Option<Vec<String>> = None;
    for definition in definitions {
        let Ok(doc) = doc_from_json(&definition.parsed) else {
            continue;
        };
        let Some(trigger) = &doc.trigger.pull_request else {
            continue;
        };
        if !pattern_matches(&trigger.branches, target_branch) {
            continue;
        }
        if !trigger.paths.is_empty() {
            let paths = if let Some(paths) = &paths_cache {
                paths.clone()
            } else {
                let paths = changed_paths(&dir, base_oid, head_oid).await;
                paths_cache = Some(paths.clone());
                paths
            };
            if !paths_match(&trigger.paths, &paths) {
                continue;
            }
        }
        let event_key = format!("pr:{pr_id}:{head_oid}:{base_oid}:{}", definition.name);
        create_run(
            tx,
            repo_id,
            &definition,
            "pull_request",
            &format!("refs/heads/{target_branch}"),
            target_branch,
            "",
            head_oid,
            Some(base_oid),
            Some(pr_id),
            Some(&event_key),
            actor,
        )
        .await?;
    }
    Ok(())
}

fn cron_field_matches(field: &str, value: u32, min: u32, max: u32) -> bool {
    for part in field.split(',') {
        let part = part.trim();
        let (base, step) = match part.split_once('/') {
            Some((base, step)) => (base, step.parse::<u32>().ok()),
            None => (part, None),
        };
        let (start, end) = if base == "*" {
            (min, max)
        } else if let Some((start, end)) = base.split_once('-') {
            let (Ok(start), Ok(end)) = (start.parse::<u32>(), end.parse::<u32>()) else {
                return false;
            };
            (start, end)
        } else {
            let Ok(value) = base.parse::<u32>() else {
                return false;
            };
            (value, value)
        };
        let step = step.unwrap_or(1).max(1);
        if value >= start && value <= end && (value - start).is_multiple_of(step) {
            return true;
        }
    }
    false
}

fn cron_matches(cron: &str, time: &DateTime<Utc>) -> bool {
    let parts: Vec<&str> = cron.split_whitespace().collect();
    if parts.len() != 5 {
        return false;
    }
    let minute = time.minute();
    let hour = time.hour();
    let day = time.day();
    let month = time.month();
    // chrono weekday: Monday=0 ... Sunday=6; cron uses Sunday=0 or 7.
    let weekday = (time.weekday().num_days_from_sunday()).to_string();
    if !cron_field_matches(parts[0], minute, 0, 59)
        || !cron_field_matches(parts[1], hour, 0, 23)
        || !cron_field_matches(parts[3], month, 1, 12)
    {
        return false;
    }
    let day_match = cron_field_matches(parts[2], day, 1, 31);
    let weekday_match = cron_field_matches(parts[4], weekday.parse().unwrap_or(0), 0, 7);
    if parts[2] != "*" && parts[4] != "*" {
        day_match || weekday_match
    } else {
        day_match && weekday_match
    }
}

async fn trigger_schedules(
    tx: &mut Tx,
    git_root: &FsPath,
    tenant: Uuid,
    repo_id: Uuid,
    actor: Uuid,
) -> Result<usize> {
    let definitions = latest_definitions(tx, repo_id).await?;
    let now = Utc::now();
    let dir = git::repo_git_dir(git_root, tenant, repo_id);
    let default_branch: String =
        sqlx::query_scalar("SELECT default_branch FROM repositories WHERE id=$1")
            .bind(repo_id)
            .fetch_one(&mut **tx)
            .await?;
    let mut triggered = 0;
    for definition in definitions {
        let Ok(doc) = doc_from_json(&definition.parsed) else {
            continue;
        };
        let Some(schedules) = &doc.trigger.schedule else {
            continue;
        };
        if !schedules
            .iter()
            .any(|schedule| cron_matches(&schedule.cron, &now))
        {
            continue;
        }
        let Ok(commit_oid) = git::resolve_commit(&dir, &default_branch).await else {
            continue;
        };
        let event_key = format!(
            "schedule:{}:{}:{}:{}",
            definition.name,
            now.format("%Y%m%d%H%M"),
            definition.version,
            commit_oid
        );
        if create_run(
            tx,
            repo_id,
            &definition,
            "schedule",
            &format!("refs/heads/{default_branch}"),
            &default_branch,
            "",
            &commit_oid,
            None,
            None,
            Some(&event_key),
            actor,
        )
        .await?
        .is_some()
        {
            triggered += 1;
        }
    }
    Ok(triggered)
}

#[derive(FromRow)]
struct ExecJob {
    id: Uuid,
    run_id: Uuid,
    name: String,
    image: String,
    commands: Value,
    timeout_seconds: i32,
    max_retries: i32,
    allow_failure: bool,
    artifacts: Value,
    reports: Value,
    cache: Value,
    resources: Value,
    pool_id: Option<Uuid>,
    repository_id: Uuid,
    commit_oid: String,
    branch: String,
    default_branch: String,
    tag: String,
    pull_request_id: Option<Uuid>,
    created_by: Uuid,
    pipeline_name: String,
    matrix: Value,
}

struct CollectedArtifact {
    name: String,
    path: String,
    size: i64,
    sha256: String,
    storage_path: String,
}

fn collect_files(root: &FsPath, directory: &FsPath, output: &mut Vec<String>, visited: &mut usize) {
    if *visited > 20_000 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == ".git" {
            continue;
        }
        if path.is_dir() {
            collect_files(root, &path, output, visited);
        } else if path.is_file() {
            *visited += 1;
            if let Ok(relative) = path.strip_prefix(root) {
                output.push(relative.to_string_lossy().replace('\\', "/"));
            }
        }
    }
}

fn artifact_matches(patterns: &[String], path: &str) -> bool {
    patterns.iter().any(|pattern| {
        git::glob_match(pattern, path)
            || path.starts_with(&format!("{}/", pattern.trim_end_matches('/')))
    })
}

fn collect_artifacts(
    git_root: &FsPath,
    tenant: Uuid,
    repo_id: Uuid,
    run_id: Uuid,
    job_id: Uuid,
    workspace: &FsPath,
    patterns: &[String],
) -> Vec<CollectedArtifact> {
    if patterns.is_empty() {
        return Vec::new();
    }
    let mut files = Vec::new();
    let mut visited = 0;
    collect_files(workspace, workspace, &mut files, &mut visited);
    let mut artifacts = Vec::new();
    for relative in files {
        if !artifact_matches(patterns, &relative) {
            continue;
        }
        let source = workspace.join(&relative);
        let Ok(bytes) = std::fs::read(&source) else {
            continue;
        };
        let digest = Sha256::digest(&bytes);
        let mut hex = String::with_capacity(digest.len() * 2);
        for byte in digest {
            hex.push_str(&format!("{byte:02x}"));
        }
        let storage_relative = format!(
            "artifacts/{}/{}/{}/{}/{}-{}",
            tenant,
            repo_id,
            run_id,
            job_id,
            Uuid::new_v4().simple(),
            relative
                .rsplit('/')
                .next()
                .unwrap_or("artifact")
                .replace(' ', "_")
        );
        let destination = git_root.join(&storage_relative);
        if let Some(parent) = destination.parent()
            && std::fs::create_dir_all(parent).is_err()
        {
            continue;
        }
        if std::fs::copy(&source, &destination).is_err() {
            continue;
        }
        artifacts.push(CollectedArtifact {
            name: relative.clone(),
            path: relative,
            size: bytes.len() as i64,
            sha256: hex,
            storage_path: storage_relative,
        });
        if artifacts.len() >= 100 {
            break;
        }
    }
    artifacts
}

async fn execute_script(
    workspace: &FsPath,
    command: &str,
    envs: &[(String, String)],
    timeout: std::time::Duration,
    image: &str,
    resources: &Value,
) -> std::result::Result<(i32, String, bool), String> {
    let container =
        (!image.trim().is_empty()).then(|| format!("nexora-pipeline-{}", Uuid::new_v4().simple()));
    let child = if let Some(container) = &container {
        let mut command_builder = Command::new("docker");
        command_builder
            .arg("run")
            .arg("--rm")
            .arg("--name")
            .arg(container)
            .arg("--network")
            .arg("none")
            .arg("--cap-drop")
            .arg("ALL")
            .arg("--security-opt")
            .arg("no-new-privileges")
            .arg("--pids-limit")
            .arg("128");
        if let Some(cpu) = resources.get("cpu").and_then(Value::as_f64) {
            command_builder.arg("--cpus").arg(format!("{cpu:.2}"));
        }
        if let Some(memory) = resources.get("memory_mb").and_then(Value::as_i64) {
            command_builder.arg("--memory").arg(format!("{memory}m"));
        }
        command_builder
            .arg("--volume")
            .arg(format!("{}:/workspace:rw", workspace.display()))
            .arg("--workdir")
            .arg("/workspace")
            .arg("--env")
            .arg("HOME=/workspace")
            .arg("--env")
            .arg("TMPDIR=/workspace/.tmp")
            .arg("--env")
            .arg("LANG=C.UTF-8");
        for (key, value) in envs {
            command_builder.arg("--env").arg(format!("{key}={value}"));
        }
        command_builder
            .arg("--")
            .arg(image.trim())
            .arg("sh")
            .arg("-c")
            .arg(command)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        command_builder
            .spawn()
            .map_err(|error| format!("无法启动 Docker：{error}"))?
    } else {
        let mut host = Command::new("sh");
        host.arg("-c").arg(command).current_dir(workspace);
        host.env_clear();
        host.env(
            "PATH",
            std::env::var("PATH").unwrap_or_else(|_| "/usr/local/bin:/usr/bin:/bin".to_owned()),
        );
        host.env("HOME", workspace);
        host.env("TMPDIR", workspace.join(".tmp"));
        host.env("LANG", "C.UTF-8");
        for (key, value) in envs {
            host.env(key, value);
        }
        host.stdout(Stdio::piped()).stderr(Stdio::piped());
        host.kill_on_drop(true);
        host.spawn()
            .map_err(|error| format!("无法启动任务命令：{error}"))?
    };
    match tokio::time::timeout(timeout, child.wait_with_output()).await {
        Ok(Ok(output)) => {
            let mut text = String::new();
            text.push_str(&String::from_utf8_lossy(&output.stdout));
            text.push_str(&String::from_utf8_lossy(&output.stderr));
            Ok((
                output.status.code().unwrap_or(-1),
                text,
                output.status.success(),
            ))
        }
        Ok(Err(error)) => Err(format!("等待任务命令失败：{error}")),
        Err(_) => {
            if let Some(container) = &container {
                let _ = Command::new("docker")
                    .args(["rm", "-f", container])
                    .status()
                    .await;
            }
            Ok((-1, "任务执行超时\n".to_owned(), false))
        }
    }
}

fn truncate_log(logs: String) -> String {
    const LIMIT: usize = 500_000;
    if logs.chars().count() <= LIMIT {
        logs
    } else {
        logs.chars().take(LIMIT).collect::<String>() + "\n…（日志已截断）"
    }
}

fn xml_unescape(value: &str) -> String {
    value
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

fn xml_attrs(input: &str) -> Vec<(String, String)> {
    let bytes = input.as_bytes();
    let mut attrs = Vec::new();
    let mut pos = 0;
    while pos < bytes.len() {
        while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        if pos >= bytes.len() {
            break;
        }
        let name_start = pos;
        while pos < bytes.len()
            && !bytes[pos].is_ascii_whitespace()
            && bytes[pos] != b'='
            && bytes[pos] != b'/'
        {
            pos += 1;
        }
        let name = &input[name_start..pos];
        while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        if pos >= bytes.len() || bytes[pos] != b'=' {
            break;
        }
        pos += 1;
        while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        if pos >= bytes.len() || (bytes[pos] != b'"' && bytes[pos] != b'\'') {
            break;
        }
        let quote = bytes[pos];
        pos += 1;
        let value_start = pos;
        while pos < bytes.len() && bytes[pos] != quote {
            pos += 1;
        }
        let value = &input[value_start..pos];
        if pos < bytes.len() {
            pos += 1;
        }
        if !name.is_empty() {
            attrs.push((name.to_owned(), xml_unescape(value)));
        }
    }
    attrs
}

fn xml_attr<'a>(attrs: &'a [(String, String)], name: &str) -> Option<&'a str> {
    attrs
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
}

fn xml_f64(attrs: &[(String, String)], name: &str) -> f64 {
    xml_attr(attrs, name)
        .and_then(|value| value.trim().parse::<f64>().ok())
        .filter(|value| value.is_finite() && *value >= 0.0)
        .unwrap_or(0.0)
}

fn xml_usize(attrs: &[(String, String)], name: &str) -> usize {
    xml_attr(attrs, name)
        .and_then(|value| value.trim().parse::<usize>().ok())
        .unwrap_or(0)
}

fn xml_message(body: &str, tag: &str) -> Option<String> {
    let needle = format!("<{tag}");
    let start = body.find(&needle)?;
    let tag_end = body[start..].find('>')? + start;
    let attrs = xml_attrs(&body[start + needle.len()..tag_end]);
    if let Some(message) = xml_attr(&attrs, "message") {
        let message = message.trim();
        if !message.is_empty() {
            return Some(message.chars().take(1000).collect());
        }
    }
    let content_start = tag_end + 1;
    let close = format!("</{tag}>");
    let content_end = body[content_start..].find(&close)? + content_start;
    let text = body[content_start..content_end].trim();
    (!text.is_empty()).then(|| text.chars().take(1000).collect())
}

fn junit_report(file: &str, content: &str) -> Value {
    let mut suite_attrs = Vec::new();
    let mut suite_name: Option<String> = None;
    if let Some(start) = content.find("<testsuite") {
        let after = start + "<testsuite".len();
        if let Some(end) = content[after..].find('>') {
            suite_attrs = xml_attrs(&content[after..after + end]);
            suite_name = xml_attr(&suite_attrs, "name").map(str::to_owned);
        }
    }
    let mut cases = Vec::new();
    let mut total = 0usize;
    let mut failures = 0usize;
    let mut errors = 0usize;
    let mut skipped = 0usize;
    let mut duration = 0.0;
    let mut cursor = 0usize;
    while cursor < content.len() {
        let Some(relative) = content[cursor..].find("<testcase") else {
            break;
        };
        let start = cursor + relative;
        let after = start + "<testcase".len();
        let boundary = content.as_bytes().get(after).copied();
        if !matches!(boundary, Some(b' ' | b'\t' | b'\r' | b'\n' | b'>' | b'/')) {
            cursor = after;
            continue;
        }
        let Some(tag_end_rel) = content[after..].find('>') else {
            break;
        };
        let tag_end = after + tag_end_rel;
        let tag = &content[after..tag_end];
        let attrs = xml_attrs(tag);
        let self_closing = tag.trim_end().ends_with('/');
        let body_start = tag_end + 1;
        let (body_end, next_cursor) = if self_closing {
            (body_start, body_start)
        } else if let Some(close) = content[body_start..].find("</testcase>") {
            (body_start + close, body_start + close + "</testcase>".len())
        } else {
            let next = content[body_start..]
                .find("<testcase")
                .map_or(content.len(), |offset| body_start + offset);
            (next, next)
        };
        let body = &content[body_start..body_end];
        total += 1;
        let status = if body.contains("<error") {
            errors += 1;
            "error"
        } else if body.contains("<failure") {
            failures += 1;
            "failure"
        } else if body.contains("<skipped") {
            skipped += 1;
            "skipped"
        } else {
            "passed"
        };
        duration += xml_f64(&attrs, "time");
        if cases.len() < 500 {
            let mut case = json!({
                "name": xml_attr(&attrs, "name").unwrap_or("未命名测试"),
                "classname": xml_attr(&attrs, "classname").unwrap_or(""),
                "status": status,
                "time_seconds": xml_f64(&attrs, "time"),
            });
            if let Some(message) = match status {
                "error" => xml_message(body, "error"),
                "failure" => xml_message(body, "failure"),
                "skipped" => xml_message(body, "skipped"),
                _ => None,
            } {
                case["message"] = json!(message);
            }
            cases.push(case);
        }
        cursor = next_cursor.max(body_start);
    }
    if total == 0 {
        // 某些 JUnit 生成器只写汇总属性；没有 testcase 节点时回退到 testsuite 统计。
        if let Some(tests) = xml_attr(&suite_attrs, "tests") {
            total = xml_usize(&suite_attrs, "tests").max(tests.trim().parse().unwrap_or(0));
        }
        failures = xml_usize(&suite_attrs, "failures");
        errors = xml_usize(&suite_attrs, "errors");
        skipped = xml_usize(&suite_attrs, "skipped");
        duration = xml_f64(&suite_attrs, "time");
    }
    let passed = total.saturating_sub(failures + errors + skipped);
    let name = suite_name
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| file.rsplit('/').next().unwrap_or(file).to_owned());
    let mut report = json!({
        "file": file,
        "name": name,
        "tests": total,
        "passed": passed,
        "failures": failures,
        "errors": errors,
        "skipped": skipped,
        "duration_seconds": (duration * 1000.0).round() / 1000.0,
        "cases": cases,
    });
    if total == 0 && suite_attrs.is_empty() {
        report["error"] = json!("未找到 JUnit testsuite 或 testcase");
    }
    report
}

fn parse_test_reports(workspace: &FsPath, reports: &Value) -> Vec<Value> {
    let paths: Vec<String> = reports
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default();
    paths
        .into_iter()
        .map(|path| {
            let path = path.trim().to_owned();
            if path.is_empty() || path.chars().count() > 300 || !safe_path(&path) {
                return json!({
                    "file": path,
                    "name": path,
                    "tests": 0,
                    "passed": 0,
                    "failures": 0,
                    "errors": 0,
                    "skipped": 0,
                    "duration_seconds": 0.0,
                    "cases": [],
                    "error": "测试报告路径不合法",
                });
            }
            let file = workspace.join(&path);
            let metadata = match std::fs::metadata(&file) {
                Ok(metadata) => metadata,
                Err(_) => {
                    return json!({
                        "file": path,
                        "name": path,
                        "tests": 0,
                        "passed": 0,
                        "failures": 0,
                        "errors": 0,
                        "skipped": 0,
                        "duration_seconds": 0.0,
                        "cases": [],
                        "error": "测试报告文件不存在",
                    });
                }
            };
            if metadata.len() > 2 * 1024 * 1024 {
                return json!({
                    "file": path,
                    "name": path,
                    "tests": 0,
                    "passed": 0,
                    "failures": 0,
                    "errors": 0,
                    "skipped": 0,
                    "duration_seconds": 0.0,
                    "cases": [],
                    "error": "测试报告文件超过 2MB 限制",
                });
            }
            match std::fs::read_to_string(&file) {
                Ok(content) => junit_report(&path, &content),
                Err(_) => json!({
                    "file": path,
                    "name": path,
                    "tests": 0,
                    "passed": 0,
                    "failures": 0,
                    "errors": 0,
                    "skipped": 0,
                    "duration_seconds": 0.0,
                    "cases": [],
                    "error": "测试报告文件无法读取",
                }),
            }
        })
        .collect()
}

fn cache_config(cache: &Value) -> Option<(String, Vec<String>)> {
    let object = cache.as_object()?;
    let key = object.get("key")?.as_str()?.trim().to_owned();
    let paths: Vec<String> = object
        .get("paths")?
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
        .map(|path| path.trim().to_owned())
        .filter(|path| safe_path(path))
        .collect();
    (!key.is_empty() && !paths.is_empty()).then_some((key, paths))
}

fn cache_archive_path(git_root: &FsPath, tenant: Uuid, repository_id: Uuid, key: &str) -> PathBuf {
    let digest = Sha256::digest(key.as_bytes());
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        hex.push_str(&format!("{byte:02x}"));
    }
    git_root
        .join("cache")
        .join(tenant.to_string())
        .join(repository_id.to_string())
        .join(format!("{hex}.tar.gz"))
}

fn cache_allowed(job: &ExecJob) -> bool {
    // PR 与功能分支不信任缓存；只对默认分支任务恢复和保存。
    job.pull_request_id.is_none() && !job.branch.is_empty() && job.branch == job.default_branch
}

async fn restore_cache(
    git_root: &FsPath,
    tenant: Uuid,
    repository_id: Uuid,
    workspace: &FsPath,
    cache: &Value,
) -> Option<String> {
    let (key, _) = cache_config(cache)?;
    let archive = cache_archive_path(git_root, tenant, repository_id, &key);
    if !archive.exists() {
        return Some(format!("缓存未命中：{key}\n"));
    }
    match Command::new("tar")
        .arg("-xzf")
        .arg(&archive)
        .arg("-C")
        .arg(workspace)
        .status()
        .await
    {
        Ok(status) if status.success() => Some(format!("已恢复缓存：{key}\n")),
        _ => Some("缓存恢复失败\n".to_owned()),
    }
}

async fn save_cache(
    git_root: &FsPath,
    tenant: Uuid,
    repository_id: Uuid,
    workspace: &FsPath,
    cache: &Value,
) -> Option<String> {
    let (key, paths) = cache_config(cache)?;
    let existing: Vec<String> = paths
        .into_iter()
        .filter(|path| workspace.join(path).exists())
        .collect();
    if existing.is_empty() {
        return None;
    }
    let archive = cache_archive_path(git_root, tenant, repository_id, &key);
    let parent = archive.parent()?;
    if let Err(error) = std::fs::create_dir_all(parent) {
        return Some(format!("缓存保存失败：{error}\n"));
    }
    let temp = parent.join(format!(
        "{}.{}.tmp",
        archive.file_name()?.to_string_lossy(),
        Uuid::new_v4().simple()
    ));
    let mut command = Command::new("tar");
    command
        .arg("-czf")
        .arg(&temp)
        .arg("-C")
        .arg(workspace)
        .arg("--");
    for path in &existing {
        command.arg(path);
    }
    match command.output().await {
        Ok(output) if output.status.success() => match std::fs::rename(&temp, &archive) {
            Ok(()) => Some(format!("已保存缓存：{key}\n")),
            Err(_) => {
                let _ = std::fs::remove_file(&temp);
                Some("缓存保存失败\n".to_owned())
            }
        },
        _ => {
            let _ = std::fs::remove_file(&temp);
            Some("缓存保存失败\n".to_owned())
        }
    }
}

async fn run_runner_step(
    pool: &PgPool,
    tenant: Uuid,
    job: &ExecJob,
    workspace: &FsPath,
    command: &str,
    envs: &[(String, String)],
    timeout: std::time::Duration,
) -> std::result::Result<(i32, String, bool), String> {
    let Some(pool_id) = job.pool_id else {
        return Err("任务未配置执行资源池".to_owned());
    };
    let mut env_map = serde_json::Map::new();
    for (key, value) in envs {
        env_map.insert(key.clone(), Value::String(value.clone()));
    }
    let workspace = std::fs::canonicalize(workspace)
        .map(|value| value.to_string_lossy().into_owned())
        .unwrap_or_else(|_| workspace.to_string_lossy().into_owned());
    let payload = json!({
        "image": job.image,
        "cmd": command,
        "workspace": workspace,
        "env": env_map,
        "timeout_seconds": timeout.as_secs().clamp(1, 86_400),
        "pipeline_job_id": job.id,
        "pipeline_run_id": job.run_id,
        "commit_oid": job.commit_oid,
    });
    let mut tx = pool.begin().await.map_err(|error| error.to_string())?;
    crate::modules::scope(&mut tx, tenant)
        .await
        .map_err(|_| "无法设置租户上下文".to_owned())?;
    let runner_job_id: Uuid =
        super::jobs::enqueue(&mut tx, None, pool_id, "pipeline_step", &payload, 3)
            .await
            .map_err(|error| error.to_string())?;
    sqlx::query(
        "INSERT INTO job_logs(tenant_id,job_id,message)
         VALUES(current_tenant(),$1,'流水线步骤进入执行节点队列')",
    )
    .bind(runner_job_id)
    .execute(&mut *tx)
    .await
    .map_err(|error| error.to_string())?;
    tx.commit().await.map_err(|error| error.to_string())?;
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let mut poll_tx = pool.begin().await.map_err(|error| error.to_string())?;
        crate::modules::scope(&mut poll_tx, tenant)
            .await
            .map_err(|_| "无法设置租户上下文".to_owned())?;
        let row: Option<(String, Option<Value>, Option<String>, i32)> = sqlx::query_as(
            "SELECT status,result,error,attempts FROM jobs
             WHERE tenant_id=current_tenant() AND id=$1",
        )
        .bind(runner_job_id)
        .fetch_optional(&mut *poll_tx)
        .await
        .map_err(|error| error.to_string())?;
        poll_tx.commit().await.map_err(|error| error.to_string())?;
        let Some((status, result, error, attempts)) = row else {
            return Err("执行任务不存在".to_owned());
        };
        match status.as_str() {
            "completed" => {
                let result = result.unwrap_or_else(|| json!({}));
                if result.get("simulated").and_then(Value::as_bool) == Some(true) {
                    return Err("模拟回执不能作为流水线正式结果".to_owned());
                }
                let exit_code = result
                    .get("exit_code")
                    .and_then(Value::as_i64)
                    .ok_or_else(|| "执行回执缺少退出码".to_owned())?
                    as i32;
                let identity_valid = result
                    .get("adapter")
                    .and_then(Value::as_str)
                    .is_some_and(|adapter| !adapter.trim().is_empty() && adapter != "simulate")
                    && result.get("runner_id").and_then(Value::as_str).is_some()
                    && result.get("job_id").and_then(Value::as_str)
                        == Some(runner_job_id.to_string()).as_deref()
                    && result.get("attempt").and_then(Value::as_i64) == Some(i64::from(attempts))
                    && result.get("pipeline_job_id").and_then(Value::as_str)
                        == Some(job.id.to_string()).as_deref()
                    && result.get("pipeline_run_id").and_then(Value::as_str)
                        == Some(job.run_id.to_string()).as_deref()
                    && result.get("commit_oid").and_then(Value::as_str)
                        == Some(job.commit_oid.as_str());
                if !identity_valid {
                    return Err("执行回执的节点、尝试号或目标版本不匹配".to_owned());
                }
                let stdout = result.get("stdout").and_then(Value::as_str).unwrap_or("");
                let stderr = result.get("stderr").and_then(Value::as_str).unwrap_or("");
                let logs = format!("{stdout}{stderr}");
                return Ok((exit_code, logs, exit_code == 0));
            }
            "failed" | "cancelled" | "uncertain" => {
                return Err(error.unwrap_or_else(|| format!("执行节点返回状态 {status}")));
            }
            _ => {}
        }
        if tokio::time::Instant::now() >= deadline {
            if let Ok(mut timeout_tx) = pool.begin().await
                && crate::modules::scope(&mut timeout_tx, tenant).await.is_ok()
            {
                let message = if status == "queued" {
                    "流水线排队超时，任务已取消"
                } else {
                    "流水线执行超时，实际结果待核对"
                };
                let _ = super::jobs::timeout(
                    &mut timeout_tx,
                    runner_job_id,
                    status == "queued",
                    message,
                )
                .await;
                let _ = timeout_tx.commit().await;
            }
            return Err(if status == "queued" {
                "等待执行节点排队超时，任务已取消".to_owned()
            } else {
                "执行节点超时，实际结果待核对".to_owned()
            });
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}

async fn run_job(
    git_root: &FsPath,
    tenant: Uuid,
    job: &ExecJob,
    pool: &PgPool,
) -> (bool, String, Value, Vec<CollectedArtifact>, bool) {
    let workspace_root = crate::execution_root_dir()
        .join("pipelines")
        .join(tenant.to_string())
        .join(job.run_id.to_string());
    if let Err(error) = std::fs::create_dir_all(&workspace_root) {
        return (
            false,
            format!("无法创建工作目录：{error}"),
            json!({"error":error.to_string()}),
            Vec::new(),
            false,
        );
    }
    let workspace = workspace_root.join(job.id.to_string());
    let bare = git::repo_git_dir(git_root, tenant, job.repository_id);
    let cloned = git::git(
        &workspace_root,
        &[
            "clone",
            "--quiet",
            "--no-checkout",
            &bare.to_string_lossy(),
            &job.id.to_string(),
        ],
        None,
        &[],
    )
    .await;
    if !cloned.is_ok_and(|output| output.status.success()) {
        let _ = std::fs::remove_dir_all(&workspace);
        return (
            false,
            "无法检出仓库".to_owned(),
            json!({"error":"checkout_failed"}),
            Vec::new(),
            false,
        );
    }
    let checked_out = git::git(
        &workspace,
        &["checkout", "--quiet", "--detach", &job.commit_oid],
        None,
        &[],
    )
    .await;
    if !checked_out.is_ok_and(|output| output.status.success()) {
        let _ = std::fs::remove_dir_all(&workspace);
        return (
            false,
            "无法检出指定提交".to_owned(),
            json!({"error":"checkout_commit_failed"}),
            Vec::new(),
            false,
        );
    }
    let _ = std::fs::create_dir_all(workspace.join(".tmp"));
    let mut cache_log = String::new();
    if cache_allowed(job)
        && let Some(message) =
            restore_cache(git_root, tenant, job.repository_id, &workspace, &job.cache).await
    {
        cache_log.push_str(&message);
    }
    let mut envs = vec![
        ("CI".to_owned(), "true".to_owned()),
        ("NEXORA_REPO_ID".to_owned(), job.repository_id.to_string()),
        ("NEXORA_COMMIT".to_owned(), job.commit_oid.clone()),
        ("NEXORA_BRANCH".to_owned(), job.branch.clone()),
        ("NEXORA_TAG".to_owned(), job.tag.clone()),
        ("NEXORA_RUN_ID".to_owned(), job.run_id.to_string()),
        ("NEXORA_JOB_ID".to_owned(), job.id.to_string()),
        ("NEXORA_JOB_NAME".to_owned(), job.name.clone()),
        ("NEXORA_PIPELINE".to_owned(), job.pipeline_name.clone()),
    ];
    if let Some(pr) = job.pull_request_id {
        envs.push(("NEXORA_PULL_REQUEST_ID".to_owned(), pr.to_string()));
    }
    if let Some(matrix) = job.matrix.as_object() {
        for (key, value) in matrix {
            envs.push((
                format!("NEXORA_MATRIX_{}", key.to_uppercase().replace('-', "_")),
                matrix_text(value),
            ));
        }
    }
    let commands: Vec<String> = job
        .commands
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let started = std::time::Instant::now();
    let total_timeout = std::time::Duration::from_secs(job.timeout_seconds.max(1) as u64);
    let mut logs = cache_log;
    let mut success = !commands.is_empty();
    let mut timed_out = false;
    for (index, command) in commands.iter().enumerate() {
        let elapsed = started.elapsed();
        if elapsed >= total_timeout {
            timed_out = true;
            success = false;
            logs.push_str("任务执行超时\n");
            break;
        }
        logs.push_str(&format!("$ 步骤 {}\n", index + 1));
        let production = std::env::var("NEXORA_ENV").is_ok_and(|value| value == "production");
        let step = if job.pool_id.is_some() && (production || !job.image.trim().is_empty()) {
            run_runner_step(
                pool,
                tenant,
                job,
                &workspace,
                command,
                &envs,
                total_timeout - elapsed,
            )
            .await
        } else if production {
            Err("生产环境禁止 Worker 本地执行，请配置受信执行资源池".to_owned())
        } else {
            execute_script(
                &workspace,
                command,
                &envs,
                total_timeout - elapsed,
                &job.image,
                &job.resources,
            )
            .await
        };
        match step {
            Ok((code, text, ok)) => {
                logs.push_str(&text);
                if !logs.ends_with('\n') {
                    logs.push('\n');
                }
                if !ok {
                    logs.push_str(&format!("步骤 {} 失败，退出码 {code}\n", index + 1));
                    success = false;
                    break;
                }
            }
            Err(error) => {
                logs.push_str(&format!("步骤 {} 启动失败：{error}\n", index + 1));
                success = false;
                break;
            }
        }
    }
    if success
        && cache_allowed(job)
        && let Some(message) =
            save_cache(git_root, tenant, job.repository_id, &workspace, &job.cache).await
    {
        logs.push_str(&message);
    }
    let mut artifacts = if success {
        let patterns: Vec<String> = job
            .artifacts
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(ToOwned::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        collect_artifacts(
            git_root,
            tenant,
            job.repository_id,
            job.run_id,
            job.id,
            &workspace,
            &patterns,
        )
    } else {
        Vec::new()
    };
    let test_reports = parse_test_reports(&workspace, &job.reports);
    if !artifacts.is_empty() {
        let total: i64 = artifacts.iter().map(|artifact| artifact.size).sum();
        let mut capacity_ok = true;
        let mut tx = match pool.begin().await {
            Ok(tx) => Some(tx),
            Err(_) => {
                capacity_ok = false;
                None
            }
        };
        if let Some(tx) = tx.as_mut()
            && (super::scope(tx, tenant).await.is_err()
                || super::repository::ensure_repository_capacity(
                    tx,
                    job.repository_id,
                    total,
                    git_root,
                )
                .await
                .is_err())
        {
            capacity_ok = false;
        }
        if !capacity_ok {
            for artifact in &artifacts {
                let _ = std::fs::remove_file(git_root.join(&artifact.storage_path));
            }
            artifacts.clear();
            success = false;
            logs.push_str("\n仓库容量配额不足或无法校验，已丢弃制品。");
        }
    }
    let _ = std::fs::remove_dir_all(&workspace);
    (
        success,
        truncate_log(logs),
        json!({
            "exit_code": if success { 0 } else { 1 },
            "timed_out": timed_out,
            "allow_failure": job.allow_failure,
            "test_reports": test_reports,
        }),
        artifacts,
        timed_out,
    )
}

async fn report_job_check(
    tx: &mut Tx,
    repo_id: Uuid,
    head_oid: &str,
    job_name: &str,
    conclusion: &str,
    actor: Uuid,
) -> Result<()> {
    let attempt: i32 = sqlx::query_scalar(
        "SELECT COALESCE(max(attempt),0)+1 FROM check_runs
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND head_oid=$2 AND name=$3",
    )
    .bind(repo_id)
    .bind(head_oid)
    .bind(job_name)
    .fetch_one(&mut **tx)
    .await?;
    sqlx::query(
        "INSERT INTO check_runs(tenant_id,repository_id,name,head_oid,status,conclusion,
           source,attempt,created_by)
         VALUES(current_tenant(),$1,$2,$3,'completed',$4,'pipeline',$5,$6)",
    )
    .bind(repo_id)
    .bind(job_name)
    .bind(head_oid)
    .bind(conclusion)
    .bind(attempt)
    .bind(actor)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn finish_job(
    pool: &PgPool,
    tenant: Uuid,
    job: &ExecJob,
    success: bool,
    logs: String,
    result: Value,
    artifacts: Vec<CollectedArtifact>,
    timed_out: bool,
) -> std::result::Result<(), String> {
    let mut tx = pool.begin().await.map_err(|error| error.to_string())?;
    crate::modules::scope(&mut tx, tenant)
        .await
        .map_err(|_| "无法设置租户上下文".to_owned())?;
    let current: Option<(String, i32, bool)> = sqlx::query_as(
        "SELECT status,attempt,allow_failure FROM pipeline_jobs
         WHERE tenant_id=current_tenant() AND id=$1 FOR UPDATE",
    )
    .bind(job.id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|error| error.to_string())?;
    let run_status: Option<String> = sqlx::query_scalar(
        "SELECT status FROM pipeline_runs WHERE tenant_id=current_tenant() AND id=$1",
    )
    .bind(job.run_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|error| error.to_string())?;
    let Some((status, attempt, allow_failure)) = current else {
        tx.commit().await.map_err(|error| error.to_string())?;
        return Ok(());
    };
    if status != "running" || run_status.as_deref() == Some("cancelled") {
        let attempt_status = "cancelled";
        sqlx::query(
            "UPDATE pipeline_job_attempts SET status=$3,logs=$4,result=$5,finished_at=now()
             WHERE tenant_id=current_tenant() AND job_id=$1 AND attempt=$2",
        )
        .bind(job.id)
        .bind(attempt)
        .bind(attempt_status)
        .bind(&logs)
        .bind(&result)
        .execute(&mut *tx)
        .await
        .map_err(|error| error.to_string())?;
        tx.commit().await.map_err(|error| error.to_string())?;
        return Ok(());
    }
    let attempt_status = if success { "success" } else { "failure" };
    sqlx::query(
        "UPDATE pipeline_job_attempts SET status=$3,logs=$4,result=$5,finished_at=now()
         WHERE tenant_id=current_tenant() AND job_id=$1 AND attempt=$2",
    )
    .bind(job.id)
    .bind(attempt)
    .bind(attempt_status)
    .bind(&logs)
    .bind(&result)
    .execute(&mut *tx)
    .await
    .map_err(|error| error.to_string())?;
    let artifact_retention_days: i32 = sqlx::query_scalar(
        "SELECT artifact_retention_days FROM repositories
         WHERE tenant_id=current_tenant() AND id=$1",
    )
    .bind(job.repository_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|error| error.to_string())?
    .unwrap_or(30);
    let retry = !success && attempt <= job.max_retries;
    if success {
        sqlx::query(
            "UPDATE pipeline_jobs SET status='success',finished_at=now(),updated_at=now()
             WHERE tenant_id=current_tenant() AND id=$1",
        )
        .bind(job.id)
        .execute(&mut *tx)
        .await
        .map_err(|error| error.to_string())?;
        for artifact in &artifacts {
            sqlx::query(
                "INSERT INTO pipeline_artifacts(tenant_id,repository_id,run_id,job_id,
                   name,path,size,sha256,storage_path,expires_at)
                 VALUES(current_tenant(),$1,$2,$3,$4,$5,$6,$7,$8,
                   now()+make_interval(days => $9))",
            )
            .bind(job.repository_id)
            .bind(job.run_id)
            .bind(job.id)
            .bind(&artifact.name)
            .bind(&artifact.path)
            .bind(artifact.size)
            .bind(&artifact.sha256)
            .bind(&artifact.storage_path)
            .bind(artifact_retention_days)
            .execute(&mut *tx)
            .await
            .map_err(|error| error.to_string())?;
        }
        report_job_check(
            &mut tx,
            job.repository_id,
            &job.commit_oid,
            &job.name,
            "success",
            job.created_by,
        )
        .await
        .map_err(|_| "无法写入检查结果".to_owned())?;
    } else if retry {
        sqlx::query(
            "UPDATE pipeline_jobs SET status='queued',finished_at=NULL,updated_at=now()
             WHERE tenant_id=current_tenant() AND id=$1",
        )
        .bind(job.id)
        .execute(&mut *tx)
        .await
        .map_err(|error| error.to_string())?;
    } else {
        sqlx::query(
            "UPDATE pipeline_jobs SET status='failure',finished_at=now(),updated_at=now()
             WHERE tenant_id=current_tenant() AND id=$1",
        )
        .bind(job.id)
        .execute(&mut *tx)
        .await
        .map_err(|error| error.to_string())?;
        report_job_check(
            &mut tx,
            job.repository_id,
            &job.commit_oid,
            &job.name,
            "failure",
            job.created_by,
        )
        .await
        .map_err(|_| "无法写入检查结果".to_owned())?;
    }
    let _ = (allow_failure, timed_out);
    let pending: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pipeline_jobs
         WHERE tenant_id=current_tenant() AND run_id=$1
           AND status IN ('queued','running','waiting_approval')",
    )
    .bind(job.run_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(|error| error.to_string())?;
    if pending > 0 {
        sqlx::query(
            "UPDATE pipeline_runs SET status='in_progress',finished_at=NULL,updated_at=now()
             WHERE tenant_id=current_tenant() AND id=$1 AND status<>'cancelled'",
        )
        .bind(job.run_id)
        .execute(&mut *tx)
        .await
        .map_err(|error| error.to_string())?;
    } else {
        let failed: bool = sqlx::query_scalar(
            "SELECT EXISTS(
               SELECT 1 FROM pipeline_jobs
               WHERE tenant_id=current_tenant() AND run_id=$1
                 AND ((status='failure' AND NOT allow_failure) OR status='cancelled')
             )",
        )
        .bind(job.run_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(|error| error.to_string())?;
        sqlx::query(
            "UPDATE pipeline_runs SET status=$2,finished_at=now(),updated_at=now()
             WHERE tenant_id=current_tenant() AND id=$1 AND status<>'cancelled'",
        )
        .bind(job.run_id)
        .bind(if failed { "failure" } else { "success" })
        .execute(&mut *tx)
        .await
        .map_err(|error| error.to_string())?;
    }
    tx.commit().await.map_err(|error| error.to_string())?;
    Ok(())
}

/// 由 worker 处理流水线任务，一次最多执行 8 个任务。
pub(crate) async fn process_jobs(
    pool: &PgPool,
    tenant: Uuid,
    git_root: &FsPath,
) -> std::result::Result<usize, Box<dyn std::error::Error>> {
    {
        let mut tx = pool.begin().await?;
        crate::modules::scope(&mut tx, tenant)
            .await
            .map_err(|_| "无法设置租户上下文")?;
        crate::modules::lock(&mut tx, tenant)
            .await
            .map_err(|_| "无法获取租户锁")?;
        let repositories: Vec<(Uuid, Uuid)> = sqlx::query_as(
            "SELECT r.id,r.created_by FROM repositories r
             WHERE r.tenant_id=current_tenant() AND r.deleted_at IS NULL
               AND EXISTS (SELECT 1 FROM pipeline_definitions d
                           WHERE d.tenant_id=r.tenant_id AND d.repository_id=r.id AND d.enabled)
             ORDER BY r.id",
        )
        .fetch_all(&mut *tx)
        .await?;
        for (repository_id, created_by) in repositories {
            let _ = trigger_schedules(&mut tx, git_root, tenant, repository_id, created_by).await;
        }
        tx.commit().await?;
    }
    let mut processed = 0;
    while processed < 8 {
        let mut tx = pool.begin().await?;
        crate::modules::scope(&mut tx, tenant)
            .await
            .map_err(|_| "无法设置租户上下文")?;
        sqlx::query(
            "UPDATE pipeline_jobs j SET status='skipped',finished_at=now(),updated_at=now()
             WHERE j.tenant_id=current_tenant() AND j.status='queued'
               AND EXISTS (
                 SELECT 1 FROM pipeline_jobs dep
                 WHERE dep.tenant_id=j.tenant_id AND dep.run_id=j.run_id
                   AND dep.name=ANY(j.needs) AND dep.status IN ('failure','cancelled')
               )",
        )
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "UPDATE pipeline_runs r SET status=CASE WHEN EXISTS (
               SELECT 1 FROM pipeline_jobs j WHERE j.tenant_id=r.tenant_id AND j.run_id=r.id
                 AND ((j.status='failure' AND NOT j.allow_failure) OR j.status='cancelled')
             ) THEN 'failure' ELSE 'success' END,
               finished_at=now(),updated_at=now()
             WHERE r.tenant_id=current_tenant() AND r.status IN ('queued','in_progress')
               AND NOT EXISTS (
                 SELECT 1 FROM pipeline_jobs j WHERE j.tenant_id=r.tenant_id AND j.run_id=r.id
                   AND j.status IN ('queued','running','waiting_approval')
               )",
        )
        .execute(&mut *tx)
        .await?;
        let job: Option<ExecJob> = sqlx::query_as(
            "SELECT j.id,j.run_id,j.name,j.image,j.commands,j.timeout_seconds,j.max_retries,
               j.allow_failure,j.artifacts,j.reports,j.cache,j.resources,j.pool_id,r.repository_id,
               r.commit_oid,r.branch,repo.default_branch,r.tag,
               r.pull_request_id,r.created_by,r.pipeline_name,j.matrix
             FROM pipeline_jobs j JOIN pipeline_runs r ON r.id=j.run_id
             JOIN repositories repo ON repo.id=r.repository_id
             WHERE j.tenant_id=current_tenant() AND j.status='queued'
               AND r.status IN ('queued','in_progress')
               AND NOT EXISTS (
                 SELECT 1 FROM pipeline_jobs dep
                 WHERE dep.tenant_id=j.tenant_id AND dep.run_id=j.run_id
                   AND dep.name=ANY(j.needs) AND dep.status NOT IN ('success','skipped')
               )
               AND (
                 COALESCE((SELECT (d.parsed->>'concurrency')::int
                           FROM pipeline_definitions d WHERE d.id=r.definition_id),0) = 0
                 OR (SELECT count(*) FROM pipeline_jobs running
                     JOIN pipeline_runs rr ON rr.id=running.run_id
                     WHERE running.tenant_id=r.tenant_id AND running.status='running'
                       AND rr.repository_id=r.repository_id
                       AND rr.definition_id=r.definition_id)
                    < (SELECT (d.parsed->>'concurrency')::int
                       FROM pipeline_definitions d WHERE d.id=r.definition_id)
               )
               AND (
                 j.pool_id IS NULL OR (
                   EXISTS (SELECT 1 FROM resource_pools rp
                           WHERE rp.tenant_id=j.tenant_id AND rp.id=j.pool_id AND rp.active)
                   AND (SELECT count(*) FROM pipeline_jobs running
                        WHERE running.tenant_id=j.tenant_id AND running.pool_id=j.pool_id
                          AND running.status='running')
                     < (SELECT max_concurrent FROM resource_pools rp
                        WHERE rp.tenant_id=j.tenant_id AND rp.id=j.pool_id)
                 )
               )
             ORDER BY r.created_at,j.created_at,j.id
             LIMIT 1 FOR UPDATE OF j SKIP LOCKED",
        )
        .fetch_optional(&mut *tx)
        .await?;
        let Some(job) = job else {
            tx.commit().await?;
            break;
        };
        if let Some(pool_id) = job.pool_id {
            let pool_info: Option<(bool, i32)> = sqlx::query_as(
                "SELECT active,max_concurrent FROM resource_pools
                 WHERE tenant_id=current_tenant() AND id=$1 FOR UPDATE",
            )
            .bind(pool_id)
            .fetch_optional(&mut *tx)
            .await?;
            let pool_available = matches!(pool_info, Some((true, max)) if max > 0);
            let running: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM pipeline_jobs
                 WHERE tenant_id=current_tenant() AND pool_id=$1 AND status='running'",
            )
            .bind(pool_id)
            .fetch_one(&mut *tx)
            .await?;
            if !pool_available || running >= pool_info.map(|(_, max)| i64::from(max)).unwrap_or(0) {
                tx.rollback().await?;
                break;
            }
        }
        let next_attempt = sqlx::query_scalar::<_, i32>(
            "UPDATE pipeline_jobs SET status='running',attempt=attempt+1,
               started_at=COALESCE(started_at,now()),updated_at=now()
             WHERE tenant_id=current_tenant() AND id=$1 RETURNING attempt",
        )
        .bind(job.id)
        .fetch_one(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO pipeline_job_attempts(tenant_id,job_id,attempt,status)
             VALUES(current_tenant(),$1,$2,'running')",
        )
        .bind(job.id)
        .bind(next_attempt)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "UPDATE pipeline_runs SET status='in_progress',
               started_at=COALESCE(started_at,now()),updated_at=now()
             WHERE tenant_id=current_tenant() AND id=$1 AND status='queued'",
        )
        .bind(job.run_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        let (success, logs, result, artifacts, timed_out) =
            run_job(git_root, tenant, &job, pool).await;
        finish_job(
            pool, tenant, &job, success, logs, result, artifacts, timed_out,
        )
        .await
        .map_err(std::io::Error::other)?;
        processed += 1;
    }
    // 清理全部任务的运行状态由任务完成时更新；此处处理没有任务被领取时的收尾。
    Ok(processed)
}

/// 清理超过仓库保留期且未被包版本引用的临时制品。
pub(crate) async fn process_artifact_retention(
    pool: &PgPool,
    tenant: Uuid,
    git_root: &std::path::Path,
) -> std::result::Result<usize, Box<dyn std::error::Error>> {
    let mut tx = pool.begin().await?;
    crate::modules::scope(&mut tx, tenant)
        .await
        .map_err(|_| "无法设置租户上下文")?;
    let expired: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT a.id,a.storage_path FROM pipeline_artifacts a
         WHERE a.tenant_id=current_tenant() AND a.expires_at IS NOT NULL
           AND a.expires_at<=now()
           AND NOT EXISTS(
             SELECT 1 FROM package_versions pv
             WHERE pv.tenant_id=a.tenant_id AND pv.source_artifact_id=a.id
           )
         ORDER BY a.expires_at,a.id LIMIT 100 FOR UPDATE SKIP LOCKED",
    )
    .fetch_all(&mut *tx)
    .await?;
    let mut paths = Vec::new();
    for (id, storage_path) in &expired {
        let removed = sqlx::query(
            "DELETE FROM pipeline_artifacts
             WHERE tenant_id=current_tenant() AND id=$1
               AND NOT EXISTS(
                 SELECT 1 FROM package_versions pv
                 WHERE pv.tenant_id=pipeline_artifacts.tenant_id
                   AND pv.source_artifact_id=pipeline_artifacts.id
               )",
        )
        .bind(id)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if removed > 0 {
            paths.push(storage_path.clone());
        }
    }
    tx.commit().await?;
    for relative in &paths {
        let path = git_root.join(relative);
        if path.exists()
            && let Err(error) = std::fs::remove_file(&path)
        {
            tracing::error!(
                "failed to remove expired artifact {}: {error}",
                path.display()
            );
        }
    }
    Ok(paths.len())
}
