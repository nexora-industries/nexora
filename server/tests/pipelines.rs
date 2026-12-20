use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, header},
};
use serde_json::{Value, json};
use sqlx::{PgPool, postgres::PgConnectOptions};
use std::path::Path;
use std::process::{Command, Output};
use tower::ServiceExt;
use uuid::Uuid;

async fn call(
    app: &Router,
    cookie: &str,
    method: &str,
    path: &str,
    body: Value,
    status: u16,
) -> Value {
    let request = Request::builder()
        .method(method)
        .uri(format!("/api/v1/{path}"))
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::COOKIE, cookie)
        .body(Body::from(body.to_string()))
        .unwrap();
    let res = app.clone().oneshot(request).await.unwrap();
    let actual = res.status();
    let bytes = to_bytes(res.into_body(), 1024 * 1024 * 8).await.unwrap();
    assert_eq!(
        actual,
        status,
        "{method} {path} {}",
        String::from_utf8_lossy(&bytes)
    );
    serde_json::from_slice(&bytes).unwrap_or(Value::Null)
}

async fn raw_get(app: &Router, cookie: &str, path: &str, status: u16) -> Vec<u8> {
    let request = Request::builder()
        .method("GET")
        .uri(format!("/api/v1/{path}"))
        .header(header::COOKIE, cookie)
        .body(Body::empty())
        .unwrap();
    let res = app.clone().oneshot(request).await.unwrap();
    let actual = res.status();
    let bytes = to_bytes(res.into_body(), 1024 * 1024 * 8).await.unwrap();
    assert_eq!(actual, status);
    bytes.to_vec()
}

async fn login(app: &Router, tenant: &str, user: &str) -> String {
    let request = Request::builder()
        .method("POST")
        .uri("/api/v1/sessions")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            json!({"tenant":tenant,"username":user,"password":"Nexora-demo-42"}).to_string(),
        ))
        .unwrap();
    let res = app.clone().oneshot(request).await.unwrap();
    assert_eq!(res.status(), 200);
    res.headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned()
}

fn run_git(cwd: &Path, args: &[&str]) -> Output {
    Command::new("git")
        .current_dir(cwd)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_AUTHOR_NAME", "测试作者")
        .env("GIT_AUTHOR_EMAIL", "author@example.test")
        .env("GIT_COMMITTER_NAME", "测试作者")
        .env("GIT_COMMITTER_EMAIL", "author@example.test")
        .output()
        .unwrap()
}

fn git_ok(cwd: &Path, args: &[&str]) -> Output {
    let output = run_git(cwd, args);
    assert!(
        output.status.success(),
        "git {:?} failed: {}\n{}",
        args,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

fn auth_url(clone_url: &str, token: &str) -> String {
    let rest = clone_url.strip_prefix("http://").unwrap();
    format!("http://token:{token}@{rest}")
}

async fn setup() -> (Router, PgPool, String, std::path::PathBuf) {
    let url = std::env::var("NEXORA_TEST_DATABASE_URL")
        .expect("set NEXORA_TEST_DATABASE_URL to an isolated *_test database");
    let options = url.parse::<PgConnectOptions>().unwrap();
    assert!(
        matches!(options.get_host(), "127.0.0.1" | "localhost" | "postgres")
            && options.get_database().unwrap().ends_with("_test")
    );
    let pool = nexora::connect(&url, None).await.unwrap();
    let owner = PgPool::connect(&url).await.unwrap();
    sqlx::raw_sql(include_str!("../seed.sql"))
        .execute(&owner)
        .await
        .unwrap();
    let git_root =
        std::env::temp_dir().join(format!("nexora-pipeline-test-{}", Uuid::new_v4().simple()));
    let work =
        std::env::temp_dir().join(format!("nexora-pipeline-work-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&work).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = nexora::app_with_git(
        pool.clone(),
        false,
        git_root.clone(),
        format!("http://{addr}/git"),
        "ssh://git@127.0.0.1:2222".to_owned(),
    );
    let server = app.clone();
    tokio::spawn(async move {
        axum::serve(listener, server).await.unwrap();
    });
    (app, pool, work.to_string_lossy().into_owned(), git_root)
}

async fn wait_run(app: &Router, cookie: &str, repo_id: &str, run_id: &str) -> Value {
    let mut detail = Value::Null;
    for _ in 0..30 {
        detail = call(
            app,
            cookie,
            "GET",
            &format!("repositories/{repo_id}/runs/{run_id}"),
            json!({}),
            200,
        )
        .await;
        let status = detail["status"].as_str().unwrap_or("");
        if matches!(status, "success" | "failure" | "cancelled") {
            return detail;
        }
        tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    }
    detail
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pipelines_validate_trigger_execute_logs_artifacts_and_checks() {
    let (app, pool, work, git_root) = setup().await;
    let work = std::path::PathBuf::from(work);
    let tenant: Uuid = sqlx::query_scalar("SELECT tenant_by_code('atlas')")
        .fetch_one(&pool)
        .await
        .unwrap();
    let lin = login(&app, "atlas", "lin").await;
    let path = format!("pipe-{}", &Uuid::new_v4().simple().to_string()[..10]);
    let created = call(
        &app,
        &lin,
        "POST",
        "repositories",
        json!({"name": path, "path": path, "initialize_readme": true}),
        200,
    )
    .await;
    let repo_id = created["repository_id"].as_str().unwrap().to_owned();
    let clone_url = created["clone_url"].as_str().unwrap();
    let token = call(
        &app,
        &lin,
        "POST",
        "repository-tokens",
        json!({"name": "ci"}),
        200,
    )
    .await["token"]
        .as_str()
        .unwrap()
        .to_owned();
    let repo = work.join("repo");
    git_ok(
        &work,
        &[
            "clone",
            &auth_url(clone_url, &token),
            repo.to_str().unwrap(),
        ],
    );
    let yaml = r#"
name: ci
on:
  push:
    branches: ["feature/*"]
  pull_request:
    branches: ["main"]
  manual: true
jobs:
  build:
    script: |
      echo "building $NEXORA_COMMIT"
      mkdir -p out
      echo artifact > out/report.txt
    artifacts:
      - out/report.txt
  test:
    needs: [build]
    run: |
      echo test-ok
      test -f README.md
  lint:
    matrix:
      flavor: [a, b]
    run: echo "lint-$NEXORA_MATRIX_FLAVOR"
"#;
    // 定义校验与预览。
    let preview = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/pipeline-validate"),
        json!({"yaml": yaml}),
        200,
    )
    .await;
    assert_eq!(preview["manual"], true);
    assert_eq!(preview["jobs"].as_array().unwrap().len(), 4);
    assert!(
        preview["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|job| job["name"] == "lint (flavor=a)")
    );
    let bad = r#"
on:
  manual: true
jobs:
  a:
    needs: [b]
    run: echo a
  b:
    needs: [a]
    run: echo b
"#;
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/pipeline-validate"),
        json!({"yaml": bad}),
        422,
    )
    .await;
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/pipeline-validate"),
        json!({"yaml":"on:\n  manual: true\nconcurrency: 0\njobs:\n  a:\n    run: echo a\n"}),
        200,
    )
    .await;
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/pipeline-validate"),
        json!({"yaml":"on:\n  manual: true\nconcurrency: 1001\njobs:\n  a:\n    run: echo a\n"}),
        422,
    )
    .await;
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/pipeline-validate"),
        json!({"yaml":"on:\n  manual: true\njobs:\n  a:\n    run: echo a\n    resources:\n      memory_mb: 4\n"}),
        422,
    )
    .await;
    let saved = call(
        &app,
        &lin,
        "PUT",
        &format!("repositories/{repo_id}/pipelines/ci"),
        json!({"yaml": yaml}),
        200,
    )
    .await;
    assert_eq!(saved["version"], 1);
    let definitions = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/pipelines"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(definitions.as_array().unwrap().len(), 1);
    // 手动触发并驱动 worker 执行。
    let run = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/pipelines/ci/runs"),
        json!({}),
        200,
    )
    .await;
    let run_id = run["run_id"].as_str().unwrap().to_owned();
    for _ in 0..20 {
        nexora::worker::tick_pipelines_tenant(&pool, tenant, &git_root)
            .await
            .unwrap();
        let detail = call(
            &app,
            &lin,
            "GET",
            &format!("repositories/{repo_id}/runs/{run_id}"),
            json!({}),
            200,
        )
        .await;
        if detail["status"] == "success" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(60)).await;
    }
    let detail = wait_run(&app, &lin, &repo_id, &run_id).await;
    assert_eq!(detail["status"], "success", "{detail}");
    assert_eq!(detail["trigger_kind"], "manual");
    assert_eq!(detail["jobs"].as_array().unwrap().len(), 4);
    assert!(
        detail["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .all(|job| job["status"] == "success")
    );
    assert_eq!(detail["artifacts"].as_array().unwrap().len(), 1);
    let artifact_id = detail["artifacts"][0]["id"].as_str().unwrap().to_owned();
    let artifact = raw_get(
        &app,
        &lin,
        &format!("repositories/{repo_id}/artifacts/{artifact_id}"),
        200,
    )
    .await;
    assert_eq!(String::from_utf8_lossy(&artifact).trim(), "artifact");
    let logs = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/runs/{run_id}/logs"),
        json!({}),
        200,
    )
    .await;
    assert!(
        logs["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["logs"].as_str().unwrap_or("").contains("building"))
    );
    let commit_oid = detail["commit_oid"].as_str().unwrap().to_owned();
    let checks = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/checks?head_oid={commit_oid}"),
        json!({}),
        200,
    )
    .await;
    let names: Vec<&str> = checks
        .as_array()
        .unwrap()
        .iter()
        .filter(|check| check["source"] == "pipeline" && check["conclusion"] == "success")
        .filter_map(|check| check["name"].as_str())
        .collect();
    assert!(names.contains(&"build"));
    assert!(names.contains(&"test"));
    assert!(names.contains(&"lint (flavor=a)"));
    // 推送触发。
    git_ok(&repo, &["checkout", "-b", "feature/ci"]);
    std::fs::write(repo.join("ci.txt"), "ci\n").unwrap();
    git_ok(&repo, &["add", "ci.txt"]);
    git_ok(&repo, &["commit", "-m", "CI 改动"]);
    git_ok(&repo, &["push", "origin", "feature/ci"]);
    let runs = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/runs?trigger=push&branch=feature/ci"),
        json!({}),
        200,
    )
    .await;
    let pushed = runs
        .as_array()
        .unwrap()
        .first()
        .expect("push should trigger pipeline")
        .clone();
    let pushed_id = pushed["id"].as_str().unwrap().to_owned();
    for _ in 0..20 {
        nexora::worker::tick_pipelines_tenant(&pool, tenant, &git_root)
            .await
            .unwrap();
        let current = call(
            &app,
            &lin,
            "GET",
            &format!("repositories/{repo_id}/runs/{pushed_id}"),
            json!({}),
            200,
        )
        .await;
        if current["status"] == "success" {
            break;
        }
    }
    let pushed_detail = wait_run(&app, &lin, &repo_id, &pushed_id).await;
    assert_eq!(pushed_detail["status"], "success", "{pushed_detail}");
    // 合并请求触发。
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/pulls"),
        json!({"title":"CI 改动","source_branch":"feature/ci","target_branch":"main"}),
        200,
    )
    .await;
    let pr_runs = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/runs?trigger=pull_request"),
        json!({}),
        200,
    )
    .await;
    assert!(
        !pr_runs.as_array().unwrap().is_empty(),
        "PR should trigger pipeline"
    );
    // 运行取消。
    let manual = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/pipelines/ci/runs"),
        json!({}),
        200,
    )
    .await;
    let cancel_id = manual["run_id"].as_str().unwrap();
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/runs/{cancel_id}/cancel"),
        json!({}),
        200,
    )
    .await;
    let cancelled = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/runs/{cancel_id}"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(cancelled["status"], "cancelled");
    // 仓库归档前清理测试目录。
    let _ = std::fs::remove_dir_all(&git_root);
    let _ = std::fs::remove_dir_all(&work);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pipeline_image_job_runs_in_docker() {
    // 有 Docker 且本地已有镜像时验证容器执行；否则跳过，避免测试环境依赖外部 Docker 镜像。
    let image_ready = Command::new("docker")
        .args(["image", "inspect", "alpine:latest"])
        .output()
        .is_ok_and(|output| output.status.success());
    if !image_ready {
        return;
    }
    let (app, pool, work, git_root) = setup().await;
    let work = std::path::PathBuf::from(work);
    let tenant: Uuid = sqlx::query_scalar("SELECT tenant_by_code('atlas')")
        .fetch_one(&pool)
        .await
        .unwrap();
    let lin = login(&app, "atlas", "lin").await;
    let path = format!("image-{}", &Uuid::new_v4().simple().to_string()[..10]);
    let created = call(
        &app,
        &lin,
        "POST",
        "repositories",
        json!({"name": path, "path": path, "initialize_readme": true}),
        200,
    )
    .await;
    let repo_id = created["repository_id"].as_str().unwrap().to_owned();
    let pool_name = format!("ci-pool-{}", &Uuid::new_v4().simple().to_string()[..10]);
    let pool_created = call(
        &app,
        &lin,
        "POST",
        "resource-pools",
        json!({
            "name":pool_name,
            "kind":"docker",
            "max_concurrent":1,
            "quota_cpu":0.5,
            "quota_memory_mb":128
        }),
        200,
    )
    .await;
    let resource_pool_id = pool_created["pool_id"].as_str().unwrap().to_owned();
    let runner_created = call(
        &app,
        &lin,
        "POST",
        &format!("resource-pools/{resource_pool_id}/runners"),
        json!({"name":"流水线测试节点"}),
        200,
    )
    .await;
    let runner_uuid = Uuid::parse_str(runner_created["runner_id"].as_str().unwrap()).unwrap();
    let runner_pool = pool.clone();
    let runner_task = tokio::spawn(async move {
        loop {
            match nexora::runner::lease(&runner_pool, tenant, runner_uuid).await {
                Ok(Some(job)) => match nexora::runner::execute_docker(&job).await {
                    Ok(result) => {
                        let _ = nexora::runner::complete(
                            &runner_pool,
                            tenant,
                            runner_uuid,
                            job.id,
                            job.lease_token,
                            result,
                        )
                        .await;
                    }
                    Err(error) => {
                        let _ = nexora::runner::fail(
                            &runner_pool,
                            tenant,
                            runner_uuid,
                            job.id,
                            job.lease_token,
                            &error,
                        )
                        .await;
                    }
                },
                _ => tokio::time::sleep(std::time::Duration::from_millis(50)).await,
            }
        }
    });
    let yaml = r#"
name: image-ci
on:
  manual: true
jobs:
  build:
    image: alpine:latest
    run: |
      echo container-ok
      test -f README.md
      mkdir -p out
      echo from-container > out/result.txt
    artifacts:
      - out/result.txt
    resources:
      cpu: 0.5
      memory_mb: 128
    pool: __POOL__
"#
    .replace("__POOL__", &pool_name);
    call(
        &app,
        &lin,
        "PUT",
        &format!("repositories/{repo_id}/pipelines/image-ci"),
        json!({"yaml": yaml}),
        200,
    )
    .await;
    let run = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/pipelines/image-ci/runs"),
        json!({}),
        200,
    )
    .await;
    let run_id = run["run_id"].as_str().unwrap().to_owned();
    let mut detail = Value::Null;
    for _ in 0..80 {
        nexora::worker::tick_pipelines_tenant(&pool, tenant, &git_root)
            .await
            .unwrap();
        detail = call(
            &app,
            &lin,
            "GET",
            &format!("repositories/{repo_id}/runs/{run_id}"),
            json!({}),
            200,
        )
        .await;
        if matches!(
            detail["status"].as_str(),
            Some("success" | "failure" | "cancelled")
        ) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    }
    assert_eq!(detail["status"], "success", "{detail}");
    assert_eq!(detail["artifacts"].as_array().unwrap().len(), 1, "{detail}");
    runner_task.abort();
    let _ = std::fs::remove_dir_all(&git_root);
    let _ = std::fs::remove_dir_all(&work);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pipeline_junit_reports_are_parsed() {
    let (app, pool, work, git_root) = setup().await;
    let work = std::path::PathBuf::from(work);
    let tenant: Uuid = sqlx::query_scalar("SELECT tenant_by_code('atlas')")
        .fetch_one(&pool)
        .await
        .unwrap();
    let lin = login(&app, "atlas", "lin").await;
    let path = format!("report-{}", &Uuid::new_v4().simple().to_string()[..10]);
    let created = call(
        &app,
        &lin,
        "POST",
        "repositories",
        json!({"name": path, "path": path, "initialize_readme": true}),
        200,
    )
    .await;
    let repo_id = created["repository_id"].as_str().unwrap().to_owned();
    let yaml = r#"
name: report-ci
on:
  manual: true
jobs:
  test:
    run: |
      mkdir -p reports
      printf '%s' '<testsuite name="unit" tests="3" failures="1" time="1.5"><testcase classname="demo" name="passes" time="0.5"/><testcase classname="demo" name="fails" time="1"><failure message="expected 1">boom</failure></testcase><testcase classname="demo" name="skips" time="0"><skipped/></testcase></testsuite>' > reports/junit.xml
    reports:
      - reports/junit.xml
"#;
    call(
        &app,
        &lin,
        "PUT",
        &format!("repositories/{repo_id}/pipelines/report-ci"),
        json!({"yaml": yaml}),
        200,
    )
    .await;
    let run = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/pipelines/report-ci/runs"),
        json!({}),
        200,
    )
    .await;
    let run_id = run["run_id"].as_str().unwrap().to_owned();
    let mut detail = Value::Null;
    for _ in 0..80 {
        nexora::worker::tick_pipelines_tenant(&pool, tenant, &git_root)
            .await
            .unwrap();
        detail = call(
            &app,
            &lin,
            "GET",
            &format!("repositories/{repo_id}/runs/{run_id}"),
            json!({}),
            200,
        )
        .await;
        if matches!(
            detail["status"].as_str(),
            Some("success" | "failure" | "cancelled")
        ) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    }
    assert_eq!(detail["status"], "success", "{detail}");
    let report = &detail["attempts"][0]["result"]["test_reports"][0];
    assert_eq!(report["name"], "unit");
    assert_eq!(report["tests"], 3);
    assert_eq!(report["passed"], 1);
    assert_eq!(report["failures"], 1);
    assert_eq!(report["skipped"], 1);
    assert_eq!(report["cases"][0]["status"], "passed");
    assert_eq!(report["cases"][1]["status"], "failure");
    assert_eq!(report["cases"][1]["message"], "expected 1");
    assert_eq!(report["cases"][2]["status"], "skipped");
    // 报告路径也参与定义校验。
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/pipeline-validate"),
        json!({"yaml": "on:\n  manual: true\njobs:\n  a:\n    run: echo a\n    reports:\n      - ../secret.xml\n"}),
        422,
    )
    .await;
    let _ = std::fs::remove_dir_all(&git_root);
    let _ = std::fs::remove_dir_all(&work);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pipeline_cache_restores_on_default_branch() {
    let (app, pool, work, git_root) = setup().await;
    let work = std::path::PathBuf::from(work);
    let tenant: Uuid = sqlx::query_scalar("SELECT tenant_by_code('atlas')")
        .fetch_one(&pool)
        .await
        .unwrap();
    let lin = login(&app, "atlas", "lin").await;
    let path = format!("cache-{}", &Uuid::new_v4().simple().to_string()[..10]);
    let created = call(
        &app,
        &lin,
        "POST",
        "repositories",
        json!({"name": path, "path": path, "initialize_readme": true}),
        200,
    )
    .await;
    let repo_id = created["repository_id"].as_str().unwrap().to_owned();
    let yaml = r#"
name: cache-ci
on:
  manual: true
jobs:
  build:
    run: |
      mkdir -p cache-data
      if [ -f cache-data/value ]; then
        echo "cache-result=hit"
      else
        echo "cache-result=miss"
        echo stored > cache-data/value
      fi
    cache:
      key: demo-cache
      paths:
        - cache-data
"#;
    call(
        &app,
        &lin,
        "PUT",
        &format!("repositories/{repo_id}/pipelines/cache-ci"),
        json!({"yaml": yaml}),
        200,
    )
    .await;
    let mut logs = Vec::new();
    for _ in 0..2 {
        let run = call(
            &app,
            &lin,
            "POST",
            &format!("repositories/{repo_id}/pipelines/cache-ci/runs"),
            json!({}),
            200,
        )
        .await;
        let run_id = run["run_id"].as_str().unwrap().to_owned();
        let mut detail = Value::Null;
        for _ in 0..80 {
            nexora::worker::tick_pipelines_tenant(&pool, tenant, &git_root)
                .await
                .unwrap();
            detail = call(
                &app,
                &lin,
                "GET",
                &format!("repositories/{repo_id}/runs/{run_id}"),
                json!({}),
                200,
            )
            .await;
            if matches!(
                detail["status"].as_str(),
                Some("success" | "failure" | "cancelled")
            ) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(80)).await;
        }
        assert_eq!(detail["status"], "success", "{detail}");
        logs.push(detail["attempts"][0]["logs"].as_str().unwrap().to_owned());
    }
    assert!(logs[0].contains("cache-result=miss"), "{}", logs[0]);
    assert!(logs[1].contains("cache-result=hit"), "{}", logs[1]);
    // 非法缓存路径在定义校验阶段拒绝。
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/pipeline-validate"),
        json!({"yaml": "on:\n  manual: true\njobs:\n  a:\n    run: echo a\n    cache:\n      key: demo\n      paths:\n        - ../secret\n"}),
        422,
    )
    .await;
    let _ = std::fs::remove_dir_all(&git_root);
    let _ = std::fs::remove_dir_all(&work);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nonzero_command_fails_pipeline_checks_and_never_attests_success() {
    let (app, pool, work, git_root) = setup().await;
    let owner = PgPool::connect(&std::env::var("NEXORA_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    let tenant: Uuid = sqlx::query_scalar("SELECT tenant_by_code('atlas')")
        .fetch_one(&owner)
        .await
        .unwrap();
    let lin = login(&app, "atlas", "lin").await;
    let path = format!("pipe-exit-{}", &Uuid::new_v4().simple().to_string()[..10]);
    let created = call(
        &app,
        &lin,
        "POST",
        "repositories",
        json!({"name":path,"path":path,"initialize_readme":true}),
        200,
    )
    .await;
    let repo_id = created["repository_id"].as_str().unwrap().to_owned();
    let repo_uuid = Uuid::parse_str(&repo_id).unwrap();
    let yaml = r#"
name: nonzero
on:
  manual: true
jobs:
  fails:
    run: |
      echo deliberate-nonzero
      exit 23
"#;
    call(
        &app,
        &lin,
        "PUT",
        &format!("repositories/{repo_id}/pipelines/nonzero"),
        json!({"yaml":yaml}),
        200,
    )
    .await;
    let run = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/pipelines/nonzero/runs"),
        json!({}),
        200,
    )
    .await;
    let run_id = run["run_id"].as_str().unwrap().to_owned();
    let run_uuid = Uuid::parse_str(&run_id).unwrap();
    let mut detail = Value::Null;
    for _ in 0..30 {
        nexora::worker::tick_pipelines_tenant(&pool, tenant, &git_root)
            .await
            .unwrap();
        detail = call(
            &app,
            &lin,
            "GET",
            &format!("repositories/{repo_id}/runs/{run_id}"),
            json!({}),
            200,
        )
        .await;
        if detail["status"] == "failure" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(detail["status"], "failure", "{detail}");
    assert_eq!(detail["jobs"][0]["status"], "failure", "{detail}");
    assert_eq!(detail["attempts"][0]["status"], "failure", "{detail}");
    assert!(
        detail["attempts"][0]["logs"]
            .as_str()
            .unwrap_or("")
            .contains("deliberate-nonzero"),
        "{detail}"
    );
    let exit_code: i32 = sqlx::query_scalar(
        "SELECT (a.result->>'exit_code')::int FROM pipeline_job_attempts a
         JOIN pipeline_jobs j ON j.id=a.job_id WHERE j.run_id=$1",
    )
    .bind(run_uuid)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert_ne!(exit_code, 0, "真实非零退出必须保留在尝试结果中");
    let checks = call(
        &app,
        &lin,
        "GET",
        &format!(
            "repositories/{repo_id}/checks?head_oid={}",
            detail["commit_oid"].as_str().unwrap()
        ),
        json!({}),
        200,
    )
    .await;
    assert!(
        checks
            .as_array()
            .unwrap()
            .iter()
            .any(|check| { check["name"] == "fails" && check["conclusion"] == "failure" }),
        "{checks}"
    );
    assert!(
        !checks
            .as_array()
            .unwrap()
            .iter()
            .any(|check| { check["name"] == "fails" && check["conclusion"] == "success" }),
        "{checks}"
    );
    let success_events: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM repository_events
         WHERE repository_id=$1 AND kind IN ('pipeline.succeeded','pipeline.success','build.succeeded')",
    )
    .bind(repo_uuid)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert_eq!(success_events, 0);
    let _ = std::fs::remove_dir_all(&git_root);
    let _ = std::fs::remove_dir_all(work);
}
