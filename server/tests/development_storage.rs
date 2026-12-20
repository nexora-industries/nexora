#[test]
fn development_storage_survives_build_cleanup() {
    let dev = include_str!("../../ops/dev.sh");
    assert!(
        dev.contains("data_root=${NEXORA_DEV_DATA_ROOT:-\"$PWD/server/data\"}"),
        "development data must have a stable, configurable root"
    );
    assert!(
        dev.contains("git_root=\"$data_root/dev-git/$database\""),
        "the database-scoped storage root must live outside target"
    );

    let assignments: Vec<&str> = dev
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with("NEXORA_GIT_ROOT="))
        .collect();
    assert_eq!(
        assignments.len(),
        3,
        "migration, API and Worker must all receive an explicit storage root"
    );
    assert!(
        assignments
            .iter()
            .all(|line| *line == "NEXORA_GIT_ROOT=\"$git_root\" \\"),
        "every process must share the same persistent root: {assignments:?}"
    );
    assert!(
        dev.contains("mv \"$legacy_git_root\" \"$git_root\""),
        "the first upgraded start must preserve existing file-backed data"
    );
}

#[test]
fn backup_tools_use_the_development_storage_root_and_verify_html() {
    let backup = include_str!("../../ops/code-backup.sh");
    let restore = include_str!("../../ops/code-restore-drill.sh");
    assert!(backup.contains("git_root=${2:-server/data/dev-git/$database}"));
    assert!(restore.contains("source_git=${2:-server/data/dev-git/$source_db}"));
    assert!(
        restore.contains("FROM record_html_document_versions"),
        "restore drills must verify record HTML files, not only database rows"
    );
    assert!(
        restore.contains("FROM workspace_versions WHERE storage_key IS NOT NULL"),
        "restore drills must verify external Agent HTML working copies"
    );
}
