use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, header},
};
use serde_json::{Value, json};
use sqlx::{PgPool, postgres::PgConnectOptions};
use std::path::{Path, PathBuf};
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
) -> (String, Value) {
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
    (
        String::new(),
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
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

fn git(cwd: &Path, args: &[&str]) -> Output {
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
    let output = git(cwd, args);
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
    let rest = clone_url
        .strip_prefix("http://")
        .or_else(|| clone_url.strip_prefix("https://"))
        .expect("clone url");
    let scheme = if clone_url.starts_with("https://") {
        "https://"
    } else {
        "http://"
    };
    format!("{scheme}token:{token}@{rest}")
}

async fn setup() -> (Router, PgPool, PathBuf, String, String) {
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
    let git_root = std::env::temp_dir().join(format!("nexora-git-{}", Uuid::new_v4().simple()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = nexora::app_with_git(
        pool.clone(),
        false,
        git_root.clone(),
        format!("http://{addr}/git"),
        format!("ssh://git@{addr}:2222"),
    );
    let server = app.clone();
    tokio::spawn(async move {
        axum::serve(listener, server).await.unwrap();
    });
    let lin = login(&app, "atlas", "lin").await;
    (app, pool, git_root, lin, addr.to_string())
}

async fn owner_pool() -> PgPool {
    let url = std::env::var("NEXORA_TEST_DATABASE_URL").unwrap();
    PgPool::connect(&url).await.unwrap()
}

async fn create_token(app: &Router, cookie: &str, name: &str) -> String {
    let (_, body) = call(
        app,
        cookie,
        "POST",
        "repository-tokens",
        json!({"name": name, "scopes": ["repo:read", "repo:write"]}),
        200,
    )
    .await;
    body["token"].as_str().unwrap().to_owned()
}

async fn create_repo(app: &Router, cookie: &str, path: &str, extra: Value) -> Value {
    let mut body = json!({
        "name": path,
        "path": path,
        "description": "测试仓库",
        "initialize_readme": true,
    });
    if let Some(object) = extra.as_object() {
        for (key, value) in object {
            body[key] = value.clone();
        }
    }
    call(app, cookie, "POST", "repositories", body, 200).await.1
}

fn unique_path(prefix: &str) -> String {
    format!("{prefix}-{}", &Uuid::new_v4().simple().to_string()[..10])
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn git_http_clone_push_rules_events_and_auth() {
    let (app, _pool, git_root, lin, _addr) = setup().await;
    let owner = owner_pool().await;
    let path = unique_path("reports");
    let created = create_repo(&app, &lin, &path, json!({"namespace": "atlas-engineering"})).await;
    let repo_id = created["repository_id"].as_str().unwrap().to_owned();
    let clone_url = created["clone_url"].as_str().unwrap().to_owned();
    let repo_uuid = Uuid::parse_str(&repo_id).unwrap();
    let (initialize_status, initialize_events): (String, i64) = sqlx::query_as(
        "SELECT o.status,(SELECT count(*) FROM repository_events e
           WHERE e.repository_id=o.repository_id AND e.kind='repository.initialize'
             AND e.payload->>'operation_id'=o.id::text)
         FROM ref_operations o
         WHERE o.repository_id=$1 AND o.operation='repository.initialize'",
    )
    .bind(repo_uuid)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert_eq!(initialize_status, "succeeded");
    assert_eq!(initialize_events, 1);
    assert!(clone_url.ends_with(&format!("/atlas/atlas-engineering/{path}.git")));
    let token = create_token(&app, &lin, "git test").await;
    let work = std::env::temp_dir().join(format!("nexora-work-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&work).unwrap();
    let repo_dir = work.join("repo");
    let url = auth_url(&clone_url, &token);
    git_ok(&work, &["clone", &url, repo_dir.to_str().unwrap()]);
    let readme = std::fs::read_to_string(repo_dir.join("README.md")).unwrap();
    assert!(readme.contains(&path));
    // 提交到工作分支。
    std::fs::write(repo_dir.join("feature.txt"), "hello\n").unwrap();
    git_ok(&repo_dir, &["checkout", "-b", "feature/demo"]);
    git_ok(&repo_dir, &["add", "feature.txt"]);
    git_ok(&repo_dir, &["commit", "-m", "增加功能文件"]);
    git_ok(&repo_dir, &["push", "origin", "feature/demo"]);
    let (_, branches) = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/branches"),
        json!({}),
        200,
    )
    .await;
    let names: Vec<&str> = branches
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"feature/demo"));
    // 受保护的主分支拒绝直接推送。
    git_ok(&repo_dir, &["checkout", "main"]);
    std::fs::write(repo_dir.join("direct.txt"), "blocked\n").unwrap();
    git_ok(&repo_dir, &["add", "direct.txt"]);
    git_ok(&repo_dir, &["commit", "-m", "直接修改主分支"]);
    let rejected = git(&repo_dir, &["push", "origin", "main"]);
    assert!(!rejected.status.success(), "main should be protected");
    // 标签创建与查询。
    git_ok(&repo_dir, &["tag", "v1.0.0"]);
    git_ok(&repo_dir, &["push", "origin", "v1.0.0"]);
    let (_, tags) = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/tags"),
        json!({}),
        200,
    )
    .await;
    assert!(
        tags.as_array()
            .unwrap()
            .iter()
            .any(|t| t["name"] == "v1.0.0")
    );
    // 浏览器接口：树、文件、提交、比较、事件。
    let (_, tree) = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/tree?ref=main"),
        json!({}),
        200,
    )
    .await;
    assert!(
        tree["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["name"] == "README.md")
    );
    let (_, file) = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/file?ref=main&path=README.md"),
        json!({}),
        200,
    )
    .await;
    assert!(file["content"].as_str().unwrap().contains(&path));
    let (_, commits) = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/commits?ref=main"),
        json!({}),
        200,
    )
    .await;
    assert!(!commits.as_array().unwrap().is_empty());
    let (_, compare) = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/compare?base=main&head=feature/demo"),
        json!({}),
        200,
    )
    .await;
    assert!(
        compare["from_merge_base"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["path"] == "feature.txt")
    );
    let (_, events) = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/events"),
        json!({}),
        200,
    )
    .await;
    let events = events.as_array().unwrap();
    assert!(
        events
            .iter()
            .any(|e| e["kind"] == "push" && e["payload"]["ref"] == "refs/heads/feature/demo")
    );
    // 撤权后私有仓库不可克隆。
    let chen = login(&app, "atlas", "chen").await;
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/grants"),
        json!({"username": "chen", "role": "reader"}),
        200,
    )
    .await;
    let chen_token = create_token(&app, &chen, "chen git").await;
    let chen_work = work.join("chen");
    std::fs::create_dir_all(&chen_work).unwrap();
    let chen_repo = chen_work.join("repo");
    git_ok(
        &chen_work,
        &[
            "clone",
            &auth_url(&clone_url, &chen_token),
            chen_repo.to_str().unwrap(),
        ],
    );
    // 读者可以克隆但不能推送。
    std::fs::write(chen_repo.join("readonly.txt"), "x\n").unwrap();
    git_ok(&chen_repo, &["checkout", "-b", "reader-branch"]);
    git_ok(&chen_repo, &["add", "readonly.txt"]);
    git_ok(&chen_repo, &["commit", "-m", "读者尝试提交"]);
    let denied = git(&chen_repo, &["push", "origin", "reader-branch"]);
    assert!(!denied.status.success());
    // 撤销授权与令牌。
    let (_, grants) = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/grants"),
        json!({}),
        200,
    )
    .await;
    let membership = grants
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["username"] == "chen")
        .unwrap()["membership_id"]
        .as_str()
        .unwrap()
        .to_owned();
    call(
        &app,
        &lin,
        "DELETE",
        &format!("repositories/{repo_id}/grants/{membership}"),
        json!({}),
        200,
    )
    .await;
    let chen_after = work.join("chen-after");
    let revoked = git(
        &work,
        &[
            "clone",
            &auth_url(&clone_url, &chen_token),
            chen_after.to_str().unwrap(),
        ],
    );
    assert!(!revoked.status.success(), "revoked grant must stop clone");
    // 撤销令牌后管理员也不能克隆。
    let (_, tokens) = call(&app, &lin, "GET", "repository-tokens", json!({}), 200).await;
    let token_id = tokens
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["token_prefix"].as_str().unwrap() != "" && t["name"] == "git test")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    call(
        &app,
        &lin,
        "DELETE",
        &format!("repository-tokens/{token_id}"),
        json!({}),
        200,
    )
    .await;
    let after_revoke = work.join("after-revoke");
    let revoked_clone = git(
        &work,
        &[
            "clone",
            &auth_url(&clone_url, &token),
            after_revoke.to_str().unwrap(),
        ],
    );
    assert!(
        !revoked_clone.status.success(),
        "revoked token must stop clone"
    );
    // 仓库归档后停止推送。
    let token2 = create_token(&app, &lin, "archive test").await;
    call(
        &app,
        &lin,
        "PATCH",
        &format!("repositories/{repo_id}"),
        json!({"archived": true}),
        200,
    )
    .await;
    let archive_work = work.join("archive");
    std::fs::create_dir_all(&archive_work).unwrap();
    let archive_repo = archive_work.join("repo");
    git_ok(
        &archive_work,
        &[
            "clone",
            &auth_url(&clone_url, &token2),
            archive_repo.to_str().unwrap(),
        ],
    );
    std::fs::write(archive_repo.join("archived.txt"), "x\n").unwrap();
    git_ok(&archive_repo, &["checkout", "-b", "archived-branch"]);
    git_ok(&archive_repo, &["add", "archived.txt"]);
    git_ok(&archive_repo, &["commit", "-m", "归档后提交"]);
    let archived = git(&archive_repo, &["push", "origin", "archived-branch"]);
    assert!(!archived.status.success());
    let _ = std::fs::remove_dir_all(&git_root);
    let _ = std::fs::remove_dir_all(&work);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn repository_api_tokens_visibility_and_empty_repo() {
    let (app, _pool, git_root, lin, _addr) = setup().await;
    let owner = owner_pool().await;
    let chen = login(&app, "atlas", "chen").await;
    let zhou = login(&app, "pine", "zhou").await;
    let path = unique_path("empty");
    let created = create_repo(
        &app,
        &lin,
        &path,
        json!({"initialize_readme": false, "visibility": "tenant"}),
    )
    .await;
    let repo_id = created["repository_id"].as_str().unwrap().to_owned();
    let clone_url = created["clone_url"].as_str().unwrap().to_owned();
    let initialize_operations: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM ref_operations
         WHERE repository_id=$1 AND operation='repository.initialize'",
    )
    .bind(Uuid::parse_str(&repo_id).unwrap())
    .fetch_one(&owner)
    .await
    .unwrap();
    assert_eq!(initialize_operations, 0, "空仓库不应生成初始化意图");
    // 租户内成员可读，跨租户不可见。
    call(
        &app,
        &chen,
        "GET",
        &format!("repositories/{repo_id}"),
        json!({}),
        200,
    )
    .await;
    call(
        &app,
        &zhou,
        "GET",
        &format!("repositories/{repo_id}"),
        json!({}),
        404,
    )
    .await;
    let chen_token = create_token(&app, &chen, "chen tenant").await;
    let zhou_token = create_token(&app, &zhou, "zhou tenant").await;
    let lin_token = create_token(&app, &lin, "lin tenant").await;
    let work = std::env::temp_dir().join(format!("nexora-work-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&work).unwrap();
    let repo_dir = work.join("repo");
    git_ok(
        &work,
        &[
            "clone",
            &auth_url(&clone_url, &lin_token),
            repo_dir.to_str().unwrap(),
        ],
    );
    // 租户内成员可克隆只读。
    let chen_read = work.join("chen-read");
    git_ok(
        &work,
        &[
            "clone",
            &auth_url(&clone_url, &chen_token),
            chen_read.to_str().unwrap(),
        ],
    );
    // 空仓库由有权初始化者首次创建默认分支。
    std::fs::write(repo_dir.join("first.txt"), "first\n").unwrap();
    git_ok(&repo_dir, &["add", "first.txt"]);
    git_ok(&repo_dir, &["commit", "-m", "首个提交"]);
    git_ok(&repo_dir, &["push", "origin", "main"]);
    // 随后的直接推送被保护规则拒绝。
    std::fs::write(repo_dir.join("second.txt"), "second\n").unwrap();
    git_ok(&repo_dir, &["add", "second.txt"]);
    git_ok(&repo_dir, &["commit", "-m", "第二个提交"]);
    let second = git(&repo_dir, &["push", "origin", "main"]);
    assert!(!second.status.success());
    // 跨租户令牌不能克隆。
    let zhou_dir = work.join("zhou");
    let crossed = git(
        &work,
        &[
            "clone",
            &auth_url(&clone_url, &zhou_token),
            zhou_dir.to_str().unwrap(),
        ],
    );
    assert!(!crossed.status.success());
    // 名称与路径校验、冲突、规则版本与乐观锁。
    call(
        &app,
        &lin,
        "POST",
        "repositories",
        json!({"name": "bad", "path": "Bad Path"}),
        422,
    )
    .await;
    call(
        &app,
        &lin,
        "POST",
        "repositories",
        json!({"name": "bad", "path": &path}),
        422,
    )
    .await;
    let (_, rules) = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/rules"),
        json!({}),
        200,
    )
    .await;
    let version = rules["version"].as_i64().unwrap();
    call(
        &app,
        &lin,
        "PUT",
        &format!("repositories/{repo_id}/rules"),
        json!({"version": version, "rules": [{"pattern": "main", "rules": {"require_pr": true, "block_force": true, "block_delete": true}}]}),
        200,
    )
    .await;
    call(
        &app,
        &lin,
        "PUT",
        &format!("repositories/{repo_id}/rules"),
        json!({"version": version, "rules": []}),
        409,
    )
    .await;
    // 回收站：核对全名后删除，恢复。
    call(
        &app,
        &lin,
        "DELETE",
        &format!("repositories/{repo_id}"),
        json!({"confirm": "wrong"}),
        422,
    )
    .await;
    let full_name = created["full_name"].as_str().unwrap().to_owned();
    call(
        &app,
        &lin,
        "DELETE",
        &format!("repositories/{repo_id}"),
        json!({"confirm": full_name}),
        200,
    )
    .await;
    call(
        &app,
        &chen,
        "GET",
        &format!("repositories/{repo_id}"),
        json!({}),
        404,
    )
    .await;
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/restore"),
        json!({}),
        200,
    )
    .await;
    call(
        &app,
        &chen,
        "GET",
        &format!("repositories/{repo_id}"),
        json!({}),
        200,
    )
    .await;
    let _ = std::fs::remove_dir_all(&git_root);
    let _ = std::fs::remove_dir_all(&work);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn repository_search_finds_content_and_paths() {
    let (app, _pool, git_root, lin, _addr) = setup().await;
    let path = unique_path("search");
    let created = create_repo(&app, &lin, &path, json!({})).await;
    let repo_id = created["repository_id"].as_str().unwrap().to_owned();
    let (_, content) = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/search?q={path}&mode=content"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(content["mode"], "content");
    assert!(
        content["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["path"] == "README.md"
                && item["text"].as_str().unwrap_or("").contains(&path)),
        "{content}"
    );
    let (_, paths) = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/search?q=README&mode=path"),
        json!({}),
        200,
    )
    .await;
    assert!(
        paths["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["path"] == "README.md"),
        "{paths}"
    );
    let (_, markdown) = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/search?q=README&mode=path&language=markdown"),
        json!({}),
        200,
    )
    .await;
    assert!(
        markdown["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["path"] == "README.md")
    );
    let (_, rust_only) = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/search?q=README&mode=path&language=rust"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(rust_only["total"], 0);
    let (_, _symbols) = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/search?q=no-symbol-xyz&mode=symbol"),
        json!({}),
        200,
    )
    .await;
    let (_, none) = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/search?q=no-such-marker-xyz"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(none["total"], 0);
    let (_, branch_list) = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/branches"),
        json!({}),
        200,
    )
    .await;
    let default_branch = branch_list
        .as_array()
        .unwrap()
        .iter()
        .find(|branch| branch["default"] == true)
        .unwrap();
    assert_eq!(default_branch["ahead"], 0);
    assert_eq!(default_branch["behind"], 0);
    assert!(default_branch.get("last_pusher").is_some());
    let (_, commit_history) = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/commits"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(commit_history[0]["signature"], "N");
    let (_, no_author) = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/commits?author=no-such-author"),
        json!({}),
        200,
    )
    .await;
    assert!(no_author.as_array().unwrap().is_empty());
    let (_, future) = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/commits?since=2099-01-01"),
        json!({}),
        200,
    )
    .await;
    assert!(future.as_array().unwrap().is_empty());
    let (_, submodules) = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/submodules"),
        json!({}),
        200,
    )
    .await;
    assert!(submodules.as_array().unwrap().is_empty());
    let (_, blame) = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/blame?path=README.md"),
        json!({}),
        200,
    )
    .await;
    assert!(!blame["lines"].as_array().unwrap().is_empty(), "{blame}");
    assert!(
        blame["lines"][0]["content"]
            .as_str()
            .unwrap_or("")
            .contains(&path),
        "{blame}"
    );
    assert_eq!(blame["lines"][0]["commit"].as_str().unwrap().len(), 40);
    call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/search?q=README&mode=invalid"),
        json!({}),
        422,
    )
    .await;
    let _ = std::fs::remove_dir_all(&git_root);
}
