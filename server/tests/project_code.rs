use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, header},
};
use serde_json::{Value, json};
use sqlx::{PgPool, postgres::PgConnectOptions};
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

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn project_repository_confirm_and_record_code_links() {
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
        std::env::temp_dir().join(format!("nexora-projcode-git-{}", Uuid::new_v4().simple()));
    let app = nexora::app_with_git(
        pool.clone(),
        false,
        git_root.clone(),
        "http://127.0.0.1/git".to_owned(),
        "ssh://git@127.0.0.1:2222".to_owned(),
    );
    let lin = login(&app, "atlas", "lin").await;
    let chen = login(&app, "atlas", "chen").await;
    let templates = call(&app, &lin, "GET", "templates", json!({}), 200).await;
    let template_id = templates
        .as_array()
        .unwrap()
        .iter()
        .find(|template| template["name"] == "活动筹备")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let project = call(
        &app,
        &lin,
        "POST",
        "projects",
        json!({"name":"代码联动项目","template_id":template_id}),
        200,
    )
    .await;
    let project_id = project["project_id"].as_str().unwrap().to_owned();
    let second = call(
        &app,
        &lin,
        "POST",
        "projects",
        json!({"name":"待确认联动项目","template_id":template_id}),
        200,
    )
    .await;
    let second_project = second["project_id"].as_str().unwrap().to_owned();
    let members = call(&app, &lin, "GET", "member-options", json!({}), 200).await;
    let chen_membership = members
        .as_array()
        .unwrap()
        .iter()
        .find(|member| member["username"] == "chen")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    call(
        &app,
        &lin,
        "POST",
        &format!("projects/{second_project}/members"),
        json!({"membership_id":chen_membership,"role":"owner"}),
        200,
    )
    .await;
    let repo_path = format!("pcode-{}", &Uuid::new_v4().simple().to_string()[..10]);
    let repo = call(
        &app,
        &lin,
        "POST",
        "repositories",
        json!({"name":repo_path,"path":repo_path,"initialize_readme":true}),
        200,
    )
    .await;
    let repo_id = repo["repository_id"].as_str().unwrap().to_owned();
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/grants"),
        json!({"username":"chen","role":"reader"}),
        200,
    )
    .await;
    let branches = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/branches"),
        json!({}),
        200,
    )
    .await;
    let main_oid = branches
        .as_array()
        .unwrap()
        .iter()
        .find(|branch| branch["name"] == "main")
        .unwrap()["oid"]
        .as_str()
        .unwrap()
        .to_owned();
    // 项目负责人同时也是仓库管理员时一次确认完成。
    let linked = call(
        &app,
        &lin,
        "POST",
        &format!("projects/{project_id}/repositories"),
        json!({
            "repository_id":repo_id,
            "target_branch":"main",
            "is_default":true,
            "require_hosted_evidence":true,
        }),
        200,
    )
    .await;
    assert_eq!(linked["status"], "active");
    let repo_projects = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/projects"),
        json!({}),
        200,
    )
    .await;
    assert!(
        repo_projects
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["project_id"] == project_id && item["status"] == "active")
    );
    // 仅有项目负责人、无仓库管理员权限时需要仓库管理员确认。
    let pending = call(
        &app,
        &chen,
        "POST",
        &format!("projects/{second_project}/repositories"),
        json!({"repository_id":repo_id,"target_branch":"main"}),
        200,
    )
    .await;
    assert_eq!(pending["status"], "pending_repository");
    let confirmed = call(
        &app,
        &lin,
        "POST",
        &format!("projects/{second_project}/repositories/{repo_id}/confirm"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(confirmed["status"], "active");
    // 记录关联分支、提交和合并请求。
    let record = call(
        &app,
        &lin,
        "POST",
        &format!("projects/{project_id}/views/activity/records"),
        json!({"title":"实现代码联动","data":{}}),
        200,
    )
    .await;
    let record_id = record["record_id"].as_str().unwrap().to_owned();
    let evidence = call(
        &app,
        &lin,
        "GET",
        &format!("projects/{project_id}/records/{record_id}/code-evidence"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(evidence["ready"], false);
    assert_eq!(evidence["repositories"].as_array().unwrap().len(), 1);
    assert_eq!(evidence["repositories"][0]["require_hosted_evidence"], true);
    assert!(
        evidence["repositories"][0]["missing"]
            .as_array()
            .unwrap()
            .iter()
            .any(|message| message == "缺少已合并的合并请求")
    );
    let checked = call(
        &app,
        &lin,
        "POST",
        &format!("projects/{project_id}/checks"),
        json!({"target":"code_evidence","record_id":record_id}),
        200,
    )
    .await;
    assert_eq!(checked["allowed"], false);
    assert!(
        checked["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|blocker| blocker["message"]
                .as_str()
                .unwrap_or("")
                .contains("已合并的合并请求"))
    );
    let branch_link = call(
        &app,
        &lin,
        "POST",
        &format!("projects/{project_id}/records/{record_id}/code-links"),
        json!({
            "repository_id":repo_id,
            "kind":"branch",
            "reference":"main",
            "title":"主分支",
        }),
        200,
    )
    .await;
    assert!(branch_link["link_id"].is_string());
    let commit_link = call(
        &app,
        &lin,
        "POST",
        &format!("projects/{project_id}/records/{record_id}/code-links"),
        json!({
            "repository_id":repo_id,
            "kind":"commit",
            "reference":main_oid,
        }),
        200,
    )
    .await;
    assert!(commit_link["link_id"].is_string());
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/branches"),
        json!({"name":"feature/link","target":"main"}),
        200,
    )
    .await;
    let pr = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/pulls"),
        json!({
            "title":"代码联动评审",
            "source_branch":"feature/link",
            "target_branch":"main",
        }),
        200,
    )
    .await;
    let pr_number = pr["number"].as_u64().unwrap();
    call(
        &app,
        &lin,
        "POST",
        &format!("projects/{project_id}/records/{record_id}/code-links"),
        json!({
            "repository_id":repo_id,
            "kind":"pull_request",
            "reference":pr_number.to_string(),
        }),
        200,
    )
    .await;
    let links = call(
        &app,
        &lin,
        "GET",
        &format!("projects/{project_id}/records/{record_id}/code-links"),
        json!({}),
        200,
    )
    .await;
    let links = links.as_array().unwrap();
    assert_eq!(links.len(), 3);
    assert!(
        links
            .iter()
            .any(|link| link["kind"] == "branch" && link["oid"] == main_oid)
    );
    assert!(links.iter().any(|link| link["kind"] == "pull_request"
        && link["title"] == "代码联动评审"
        && link["record_title"] == "实现代码联动"));
    let overview = call(
        &app,
        &lin,
        "GET",
        &format!("projects/{project_id}/code"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(overview["repositories"].as_array().unwrap().len(), 1);
    assert_eq!(overview["repositories"][0]["require_hosted_evidence"], true);
    assert_eq!(overview["code_links"].as_array().unwrap().len(), 3);
    // 议题转为项目记录，重复点击返回已有关系；也可关联已有记录。
    let issue = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/issues"),
        json!({"title":"议题转记录","body":"来自仓库议题的描述"}),
        200,
    )
    .await;
    let issue_number = issue["number"].as_i64().unwrap();
    let preview = call(
        &app,
        &lin,
        "GET",
        &format!(
            "repositories/{repo_id}/issues/{issue_number}/project-record-preview?project_id={project_id}&view_key=activity"
        ),
        json!({}),
        200,
    )
    .await;
    assert_eq!(preview["can_convert"], true);
    assert_eq!(preview["title"], "议题转记录");
    assert_eq!(preview["view_key"], "activity");
    let converted = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/issues/{issue_number}/project-record"),
        json!({"project_id":project_id,"view_key":"activity"}),
        200,
    )
    .await;
    assert_eq!(converted["created"], true);
    let converted_record = converted["record_id"].as_str().unwrap().to_owned();
    let linked = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/issues/{issue_number}/project-record"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(linked["record_id"], converted_record);
    let repeated = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/issues/{issue_number}/project-record"),
        json!({"project_id":project_id,"view_key":"activity"}),
        200,
    )
    .await;
    assert_eq!(repeated["created"], false);
    assert_eq!(repeated["record_id"], converted_record);
    let converted_detail = call(
        &app,
        &lin,
        "GET",
        &format!("projects/{project_id}/records/{converted_record}"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(converted_detail["title"], "议题转记录");
    assert_eq!(converted_detail["body"], "来自仓库议题的描述");
    let second_issue = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/issues"),
        json!({"title":"关联已有记录","body":"不该复制正文"}),
        200,
    )
    .await;
    let second_number = second_issue["number"].as_i64().unwrap();
    let existing = call(
        &app,
        &lin,
        "POST",
        &format!("projects/{project_id}/views/activity/records"),
        json!({"title":"已有记录","data":{}}),
        200,
    )
    .await;
    let existing_record = existing["record_id"].as_str().unwrap().to_owned();
    let linked_existing = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/issues/{second_number}/project-record"),
        json!({"project_id":project_id,"record_id":existing_record}),
        200,
    )
    .await;
    assert_eq!(linked_existing["created"], false);
    assert_eq!(linked_existing["record_id"], existing_record);
    // 解除关联后不能继续建立代码关联。
    call(
        &app,
        &lin,
        "DELETE",
        &format!("projects/{project_id}/repositories/{repo_id}"),
        json!({}),
        200,
    )
    .await;
    call(
        &app,
        &lin,
        "POST",
        &format!("projects/{project_id}/records/{record_id}/code-links"),
        json!({
            "repository_id":repo_id,
            "kind":"branch",
            "reference":"main",
        }),
        422,
    )
    .await;
    let _ = std::fs::remove_dir_all(&git_root);
}
