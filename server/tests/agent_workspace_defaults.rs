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
    let response = app.clone().oneshot(request).await.unwrap();
    let actual = response.status();
    let bytes = to_bytes(response.into_body(), 1024 * 1024 * 8)
        .await
        .unwrap();
    assert_eq!(
        actual,
        status,
        "{method} {path}: {}",
        String::from_utf8_lossy(&bytes)
    );
    serde_json::from_slice(&bytes).unwrap_or(Value::Null)
}

async fn login(app: &Router, tenant: &str, username: &str) -> String {
    let request = Request::builder()
        .method("POST")
        .uri("/api/v1/sessions")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            json!({"tenant":tenant,"username":username,"password":"Nexora-demo-42"}).to_string(),
        ))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), 200);
    response
        .headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned()
}

async fn create_project(app: &Router, cookie: &str, name: &str) -> Uuid {
    let templates = call(app, cookie, "GET", "templates", Value::Null, 200).await;
    let template_id = templates
        .as_array()
        .unwrap()
        .iter()
        .find(|template| template["name"] == "活动筹备")
        .unwrap()["id"]
        .as_str()
        .unwrap();
    let created = call(
        app,
        cookie,
        "POST",
        "projects",
        json!({"name":name,"template_id":template_id}),
        200,
    )
    .await;
    created["project_id"].as_str().unwrap().parse().unwrap()
}

fn workspace_id(response: &Value) -> Uuid {
    assert_eq!(response["kind"], "workspace");
    assert!(response["directory"].is_null());
    response["workspace"]["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn default_workspaces_are_stable_and_scoped_to_member_and_project() {
    let url = std::env::var("NEXORA_TEST_DATABASE_URL")
        .expect("set NEXORA_TEST_DATABASE_URL to an isolated *_test database");
    let options = url.parse::<PgConnectOptions>().unwrap();
    assert!(
        matches!(options.get_host(), "127.0.0.1" | "localhost" | "postgres")
            && options.get_database().unwrap().ends_with("_test")
    );
    let storage_root = std::env::temp_dir().join(format!(
        "nexora-unified-storage-{}",
        Uuid::new_v4().simple()
    ));
    let git_root =
        std::env::temp_dir().join(format!("nexora-agent-defaults-{}", Uuid::new_v4().simple()));
    // This integration binary has one test and must never write into dev data.
    unsafe { std::env::set_var("NEXORA_WORKSPACE_ROOT", &storage_root) };
    unsafe { std::env::set_var("NEXORA_GIT_ROOT", &git_root) };
    let pool = nexora::connect(&url, None).await.unwrap();
    let owner = PgPool::connect(&url).await.unwrap();
    sqlx::raw_sql(include_str!("../seed.sql"))
        .execute(&owner)
        .await
        .unwrap();
    let app = nexora::app_with_git(
        pool,
        false,
        git_root.clone(),
        "http://127.0.0.1/git".to_owned(),
        "ssh://git@127.0.0.1:2222".to_owned(),
    );

    let platform = login(&app, "atlas", "lin").await;
    let code = format!("aw{}", Uuid::new_v4().simple());
    call(
        &app,
        &platform,
        "POST",
        "tenants",
        json!({"code":code,"name":"默认工作空间测试","administrator":{"name":"陈安","username":"chen"}}),
        200,
    )
    .await;
    let chen = login(&app, &code, "chen").await;
    let tenant_id: Uuid = sqlx::query_scalar("SELECT id FROM tenants WHERE code=$1")
        .bind(&code)
        .fetch_one(&owner)
        .await
        .unwrap();
    let chen_id: Uuid = call(&app, &chen, "GET", "me", Value::Null, 200).await["membership_id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let zhou_id: Uuid = sqlx::query_scalar(
        "INSERT INTO memberships(tenant_id,user_id,name)
         SELECT $1,id,'周宁' FROM users WHERE username='zhou'
         ON CONFLICT(tenant_id,user_id) DO UPDATE SET name=EXCLUDED.name
         RETURNING id",
    )
    .bind(tenant_id)
    .fetch_one(&owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO membership_roles(tenant_id,membership_id,role_id)
         SELECT $1,$2,id FROM roles WHERE tenant_id=$1 AND builtin
         ON CONFLICT DO NOTHING",
    )
    .bind(tenant_id)
    .bind(zhou_id)
    .execute(&owner)
    .await
    .unwrap();
    let zhou = login(&app, &code, "zhou").await;

    // Two simultaneous first lookups share one membership lock and one UUID.
    let (left, right) = tokio::join!(
        call(
            &app,
            &chen,
            "POST",
            "agent-workspaces/resolve",
            json!({"input":"default"}),
            200,
        ),
        call(
            &app,
            &chen,
            "POST",
            "agent-workspaces/resolve",
            json!({"input":"default"}),
            200,
        ),
    );
    let chen_default = workspace_id(&left);
    assert_eq!(chen_default, workspace_id(&right));
    assert_eq!(left["workspace"]["name"], "默认工作空间");
    assert_eq!(left["workspace"]["role"], "admin");
    let root_path: String =
        sqlx::query_scalar("SELECT root_path FROM agent_workspaces WHERE id=$1")
            .bind(chen_default)
            .fetch_one(&owner)
            .await
            .unwrap();
    let root = std::path::PathBuf::from(root_path);
    assert!(root.is_dir());
    let expected = std::fs::canonicalize(
        storage_root
            .join(tenant_id.to_string())
            .join("users")
            .join(chen_id.to_string())
            .join("default"),
    )
    .unwrap();
    assert_eq!(root, expected);

    let zhou_default = workspace_id(
        &call(
            &app,
            &zhou,
            "POST",
            "agent-workspaces/resolve",
            json!({"input":"default"}),
            200,
        )
        .await,
    );
    assert_ne!(chen_default, zhou_default);
    call(
        &app,
        &chen,
        "GET",
        &format!("agent-workspaces/{zhou_default}"),
        Value::Null,
        404,
    )
    .await;
    call(
        &app,
        &chen,
        "DELETE",
        &format!("agent-workspaces/{chen_default}"),
        Value::Null,
        409,
    )
    .await;
    let default_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM agent_workspaces
         WHERE tenant_id=$1 AND workspace_key='default' AND project_workspace_root_id IS NULL",
    )
    .bind(tenant_id)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert_eq!(default_count, 2);

    let project_one = create_project(&app, &chen, "默认空间项目一").await;
    let project_two = create_project(&app, &chen, "默认空间项目二").await;
    call(
        &app,
        &chen,
        "POST",
        &format!("projects/{project_one}/members"),
        json!({"membership_id":zhou_id,"role":"editor"}),
        200,
    )
    .await;
    let chen_project_one = workspace_id(
        &call(
            &app,
            &chen,
            "POST",
            "agent-workspaces/resolve",
            json!({"input":format!("project:{project_one}:default")}),
            200,
        )
        .await,
    );
    let chen_project_one_again = workspace_id(
        &call(
            &app,
            &chen,
            "POST",
            "agent-workspaces/resolve",
            json!({"input":format!("project:{project_one}:default")}),
            200,
        )
        .await,
    );
    assert_eq!(chen_project_one, chen_project_one_again);
    let chen_project_two = workspace_id(
        &call(
            &app,
            &chen,
            "POST",
            "agent-workspaces/resolve",
            json!({"input":format!("project:{project_two}:default")}),
            200,
        )
        .await,
    );
    assert_ne!(chen_project_one, chen_project_two);
    let zhou_project_one = workspace_id(
        &call(
            &app,
            &zhou,
            "POST",
            "agent-workspaces/resolve",
            json!({"input":format!("project:{project_one}:default")}),
            200,
        )
        .await,
    );
    assert_ne!(chen_project_one, zhou_project_one);
    call(
        &app,
        &zhou,
        "POST",
        "agent-workspaces/resolve",
        json!({"input":format!("project:{project_two}:default")}),
        404,
    )
    .await;

    let roots: Vec<(Uuid, Uuid)> = sqlx::query_as(
        "SELECT id,project_workspace_root_id FROM agent_workspaces
         WHERE id=ANY($1) ORDER BY id",
    )
    .bind(vec![chen_project_one, chen_project_two, zhou_project_one])
    .fetch_all(&owner)
    .await
    .unwrap();
    assert_eq!(roots.len(), 3);
    for (workspace, root) in roots {
        assert_eq!(workspace, root);
    }
    let owners: Vec<(Uuid, Uuid)> =
        sqlx::query_as("SELECT id,owner_membership_id FROM agent_workspaces WHERE id=ANY($1)")
            .bind(vec![
                chen_default,
                zhou_default,
                chen_project_one,
                zhou_project_one,
            ])
            .fetch_all(&owner)
            .await
            .unwrap();
    for (workspace, owner_id) in owners {
        let expected = if workspace == chen_default || workspace == chen_project_one {
            chen_id
        } else {
            zhou_id
        };
        assert_eq!(owner_id, expected);
    }

    // Project aliases never replace the user-level default.
    let chen_default_again = workspace_id(
        &call(
            &app,
            &chen,
            "POST",
            "agent-workspaces/resolve",
            json!({"input":"default"}),
            200,
        )
        .await,
    );
    assert_eq!(chen_default, chen_default_again);

    let project_paths: Vec<(Uuid, String, String, String)> = sqlx::query_as(
        "SELECT w.id,r.kind,r.relative_path,w.root_path
         FROM agent_workspaces w JOIN workspace_roots r ON r.id=w.workspace_root_id
         WHERE w.id=ANY($1)",
    )
    .bind(vec![chen_project_one, chen_project_two, zhou_project_one])
    .fetch_all(&owner)
    .await
    .unwrap();
    assert_eq!(project_paths.len(), 3);
    for (workspace, kind, relative, root_path) in project_paths {
        assert_eq!(kind, "user_project");
        let (member, project) = match workspace {
            id if id == chen_project_one => (chen_id, project_one),
            id if id == chen_project_two => (chen_id, project_two),
            _ => (zhou_id, project_one),
        };
        assert_eq!(
            relative,
            format!("{tenant_id}/users/{member}/projects/{project}")
        );
        assert_eq!(
            std::path::PathBuf::from(root_path),
            std::fs::canonicalize(storage_root.join(&relative)).unwrap()
        );
    }

    // Extra managed workspaces have their own stable directory, separate from
    // both the user default and every project default.
    let managed = call(
        &app,
        &chen,
        "POST",
        "agent-workspaces",
        json!({"name":"额外托管空间"}),
        200,
    )
    .await;
    let managed: Uuid = managed["id"].as_str().unwrap().parse().unwrap();
    let (kind, relative, root_path): (String, String, String) = sqlx::query_as(
        "SELECT r.kind,r.relative_path,w.root_path
         FROM agent_workspaces w JOIN workspace_roots r ON r.id=w.workspace_root_id
         WHERE w.id=$1",
    )
    .bind(managed)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert_eq!(kind, "user_managed");
    assert_eq!(
        relative,
        format!("{tenant_id}/users/{chen_id}/workspaces/{managed}")
    );
    assert_eq!(
        std::path::PathBuf::from(root_path),
        std::fs::canonicalize(storage_root.join(relative)).unwrap()
    );

    // Simulate a pre-unification directory row. The migration must copy and
    // hash-check it, switch root_path, and leave the original untouched.
    let legacy = Uuid::new_v4();
    let legacy_source = git_root.join("legacy-directory");
    std::fs::create_dir_all(&legacy_source).unwrap();
    std::fs::write(legacy_source.join("keep.txt"), "legacy content").unwrap();
    let legacy_relative = format!("{tenant_id}/users/{chen_id}/workspaces/{legacy}");
    sqlx::query(
        "INSERT INTO workspace_roots(
           id,tenant_id,project_id,kind,owner_kind,owner_membership_id,relative_path)
         VALUES($1,$2,NULL,'user_managed','user',$3,$4)",
    )
    .bind(legacy)
    .bind(tenant_id)
    .bind(chen_id)
    .bind(&legacy_relative)
    .execute(&owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO agent_workspaces(
           id,tenant_id,name,source_kind,root_path,source_label,created_by,
           workspace_root_id,source_path)
         VALUES($1,$2,'旧目录空间','directory',$3,'旧目录',$4,$1,$3)",
    )
    .bind(legacy)
    .bind(tenant_id)
    .bind(legacy_source.to_string_lossy().to_string())
    .bind(chen_id)
    .execute(&owner)
    .await
    .unwrap();
    nexora::migrate_workspace_storage(&owner, &storage_root)
        .await
        .unwrap();
    let migrated_path: String =
        sqlx::query_scalar("SELECT root_path FROM agent_workspaces WHERE id=$1")
            .bind(legacy)
            .fetch_one(&owner)
            .await
            .unwrap();
    assert_eq!(
        std::path::PathBuf::from(migrated_path),
        std::fs::canonicalize(storage_root.join(legacy_relative)).unwrap()
    );
    assert_eq!(
        std::fs::read_to_string(legacy_source.join("keep.txt")).unwrap(),
        "legacy content"
    );
    assert_eq!(
        std::fs::read_to_string(
            storage_root
                .join(tenant_id.to_string())
                .join("users")
                .join(chen_id.to_string())
                .join("workspaces")
                .join(legacy.to_string())
                .join("keep.txt")
        )
        .unwrap(),
        "legacy content"
    );

    // A missing legacy source is reported and left untouched. It must neither
    // block other migrations nor be replaced by a fabricated empty directory.
    let missing = Uuid::new_v4();
    let missing_source = git_root.join("missing-legacy-directory");
    let missing_path = missing_source.to_string_lossy().to_string();
    let missing_relative = format!("{tenant_id}/users/{chen_id}/workspaces/{missing}");
    sqlx::query(
        "INSERT INTO workspace_roots(
           id,tenant_id,project_id,kind,owner_kind,owner_membership_id,relative_path)
         VALUES($1,$2,NULL,'user_managed','user',$3,$4)",
    )
    .bind(missing)
    .bind(tenant_id)
    .bind(chen_id)
    .bind(&missing_relative)
    .execute(&owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO agent_workspaces(
           id,tenant_id,name,source_kind,root_path,source_label,created_by,
           workspace_root_id,source_path)
         VALUES($1,$2,'来源已缺失的旧空间','managed',$3,'旧目录',$4,$1,$3)",
    )
    .bind(missing)
    .bind(tenant_id)
    .bind(&missing_path)
    .bind(chen_id)
    .execute(&owner)
    .await
    .unwrap();
    nexora::migrate_workspace_storage(&owner, &storage_root)
        .await
        .unwrap();
    let retained_path: String =
        sqlx::query_scalar("SELECT root_path FROM agent_workspaces WHERE id=$1")
            .bind(missing)
            .fetch_one(&owner)
            .await
            .unwrap();
    assert_eq!(retained_path, missing_path);
    assert!(!storage_root.join(missing_relative).exists());
}
