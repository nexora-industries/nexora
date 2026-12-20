use super::repository::{load_repo, repo_not_found};
use super::*;
use crate::git;
use axum::extract::State;
use chrono::{DateTime, Duration, Utc};
use serde::Serialize;
use sqlx::FromRow;
use std::collections::BTreeMap;

pub fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new().routes(routes!(repository_stats))
}

#[derive(Serialize, ToSchema, FromRow)]
struct Contributor {
    name: String,
    commits: i64,
}

#[derive(Serialize, ToSchema)]
struct CommitFrequency {
    date: String,
    commits: i64,
}

#[derive(Serialize, ToSchema)]
struct PullStats {
    total: i64,
    open: i64,
    merged: i64,
    closed: i64,
    avg_review_wait_seconds: f64,
    avg_merge_seconds: f64,
}

#[derive(Serialize, ToSchema)]
struct BuildStats {
    total: i64,
    success: i64,
    failure: i64,
    cancelled: i64,
    success_rate: f64,
}

#[derive(Serialize, ToSchema)]
struct StorageStats {
    git_bytes: i64,
    lfs_bytes: i64,
    artifact_bytes: i64,
    package_bytes: i64,
    release_bytes: i64,
    cache_bytes: i64,
    total_bytes: i64,
    quota_bytes: i64,
}

#[derive(Serialize, ToSchema)]
struct RepositoryStats {
    repository_id: Uuid,
    generated_at: DateTime<Utc>,
    commit_total: i64,
    recent_commits_30d: i64,
    contributors: Vec<Contributor>,
    commit_frequency: Vec<CommitFrequency>,
    pull_requests: PullStats,
    builds: BuildStats,
    storage: StorageStats,
}

fn directory_bytes(root: &std::path::Path) -> i64 {
    fn visit(directory: &std::path::Path, total: &mut i64) {
        let Ok(entries) = std::fs::read_dir(directory) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                visit(&path, total);
            } else if let Ok(metadata) = entry.metadata() {
                *total += metadata.len() as i64;
            }
        }
    }
    let mut total = 0;
    visit(root, &mut total);
    total
}

#[utoipa::path(get,path="/repositories/{id}/stats",responses((status=200,body=RepositoryStats),(status=403),(status=404)))]
async fn repository_stats(
    a: Auth,
    State(app): State<App>,
    Path(id): Path<Uuid>,
) -> Result<Json<RepositoryStats>> {
    let mut tx = a.tx;
    let access = load_repo(&mut tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    let dir = git::repo_git_dir(app.git_root(), access.row.tenant_id, id);
    let branch = access.row.default_branch.clone();
    let commit_total = git::git_text(&dir, &["rev-list", "--count", &branch])
        .await
        .ok()
        .and_then(|value| value.trim().parse::<i64>().ok())
        .unwrap_or(0);
    let log = git::git_text(&dir, &["log", "-n", "5000", "--format=%an%x1f%aI", &branch])
        .await
        .unwrap_or_default();
    let now = Utc::now();
    let today = now.date_naive();
    let recent_cutoff = (today - Duration::days(90)).to_string();
    let month_cutoff = (today - Duration::days(29)).to_string();
    let mut contributors: BTreeMap<String, i64> = BTreeMap::new();
    let mut frequency: BTreeMap<String, i64> = BTreeMap::new();
    for day in 0..30 {
        let date = (today - Duration::days(day)).to_string();
        frequency.insert(date, 0);
    }
    let mut recent_commits_30d = 0;
    for record in log.lines() {
        let fields: Vec<&str> = record.split('\x1f').collect();
        if fields.len() < 2 {
            continue;
        }
        let name = fields[0].trim();
        let date = fields[1].get(..10).unwrap_or("");
        if date >= recent_cutoff.as_str() {
            *contributors.entry(name.to_owned()).or_insert(0) += 1;
        }
        if date >= month_cutoff.as_str() {
            recent_commits_30d += 1;
            if let Some(entry) = frequency.get_mut(date) {
                *entry += 1;
            }
        }
    }
    let mut contributor_list: Vec<Contributor> = contributors
        .into_iter()
        .map(|(name, commits)| Contributor { name, commits })
        .collect();
    contributor_list.sort_by(|left, right| {
        right
            .commits
            .cmp(&left.commits)
            .then_with(|| left.name.cmp(&right.name))
    });
    contributor_list.truncate(20);
    let commit_frequency = frequency
        .into_iter()
        .map(|(date, commits)| CommitFrequency { date, commits })
        .collect();
    #[derive(FromRow)]
    struct PullCounts {
        total: i64,
        open: i64,
        merged: i64,
        closed: i64,
        avg_review_wait_seconds: Option<f64>,
        avg_merge_seconds: Option<f64>,
    }
    let pulls: PullCounts = sqlx::query_as(
        "SELECT
           count(*) total,
           count(*) FILTER (WHERE state='open') open,
           count(*) FILTER (WHERE state='merged') merged,
           count(*) FILTER (WHERE state='closed') closed,
           (SELECT AVG(EXTRACT(EPOCH FROM (rw.first_review - rw.created_at)))::double precision
              FROM (
                SELECT pr.id,pr.created_at,MIN(r.created_at) first_review
                FROM pull_requests pr JOIN pull_request_reviews r
                  ON r.pull_request_id=pr.id AND r.tenant_id=pr.tenant_id
                WHERE pr.tenant_id=current_tenant() AND pr.repository_id=$1
                GROUP BY pr.id,pr.created_at
              ) rw) avg_review_wait_seconds,
           (AVG(EXTRACT(EPOCH FROM (p.merged_at - p.created_at)))
             FILTER (WHERE p.state='merged'))::double precision avg_merge_seconds
         FROM pull_requests p
         WHERE p.tenant_id=current_tenant() AND p.repository_id=$1",
    )
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
    #[derive(FromRow)]
    struct BuildCounts {
        total: i64,
        success: i64,
        failure: i64,
        cancelled: i64,
    }
    let builds: BuildCounts = sqlx::query_as(
        "SELECT count(*) total,
           count(*) FILTER (WHERE status='success') success,
           count(*) FILTER (WHERE status='failure') failure,
           count(*) FILTER (WHERE status='cancelled') cancelled
         FROM pipeline_runs
         WHERE tenant_id=current_tenant() AND repository_id=$1",
    )
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
    let completed = builds.success + builds.failure;
    let success_rate = if completed > 0 {
        builds.success as f64 * 100.0 / completed as f64
    } else {
        0.0
    };
    let lfs_bytes: i64 = sqlx::query_scalar(
        "SELECT COALESCE(sum(size),0)::bigint FROM lfs_objects
         WHERE tenant_id=current_tenant() AND repository_id=$1",
    )
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
    let artifact_bytes: i64 = sqlx::query_scalar(
        "SELECT COALESCE(sum(size),0)::bigint FROM pipeline_artifacts
         WHERE tenant_id=current_tenant() AND repository_id=$1",
    )
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
    let release_bytes: i64 = sqlx::query_scalar(
        "SELECT COALESCE(sum(size),0)::bigint FROM release_assets
         WHERE tenant_id=current_tenant() AND repository_id=$1",
    )
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
    let package_bytes: i64 = sqlx::query_scalar(
        "SELECT COALESCE(sum(size),0)::bigint FROM package_versions
         WHERE tenant_id=current_tenant() AND repository_id=$1",
    )
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
    let git_bytes = directory_bytes(&dir);
    let cache_bytes = directory_bytes(
        &app.git_root()
            .join("cache")
            .join(access.row.tenant_id.to_string())
            .join(id.to_string()),
    );
    let total_bytes =
        git_bytes + lfs_bytes + artifact_bytes + package_bytes + release_bytes + cache_bytes;
    Ok(Json(RepositoryStats {
        repository_id: id,
        generated_at: now,
        commit_total,
        recent_commits_30d,
        contributors: contributor_list,
        commit_frequency,
        pull_requests: PullStats {
            total: pulls.total,
            open: pulls.open,
            merged: pulls.merged,
            closed: pulls.closed,
            avg_review_wait_seconds: pulls.avg_review_wait_seconds.unwrap_or(0.0),
            avg_merge_seconds: pulls.avg_merge_seconds.unwrap_or(0.0),
        },
        builds: BuildStats {
            total: builds.total,
            success: builds.success,
            failure: builds.failure,
            cancelled: builds.cancelled,
            success_rate,
        },
        storage: StorageStats {
            git_bytes,
            lfs_bytes,
            artifact_bytes,
            package_bytes,
            release_bytes,
            cache_bytes,
            total_bytes,
            quota_bytes: access.row.quota_bytes,
        },
    }))
}
