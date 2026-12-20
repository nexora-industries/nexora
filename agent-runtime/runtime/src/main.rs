#[tokio::main]
async fn main() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(command) = args.first() {
        let result = match command.as_str() {
            "git-credential" => nexora_agent_runtime::git::credential_main(&args[1..]),
            "git-prepare-commit-msg" => nexora_agent_runtime::git::prepare_commit_main(&args[1..]),
            _ => Ok(()),
        };
        if matches!(
            command.as_str(),
            "git-credential" | "git-prepare-commit-msg"
        ) {
            if let Err(error) = result {
                eprintln!("Git 运行时助手失败：{error}");
                return std::process::ExitCode::FAILURE;
            }
            return std::process::ExitCode::SUCCESS;
        }
    }
    let _log_guard = match nexora_agent_runtime::logging::init_from_env() {
        Ok(guard) => guard,
        Err(error) => {
            eprintln!("agent-runtime logging initialization failed: {error}");
            return std::process::ExitCode::FAILURE;
        }
    };
    if let Err(error) = nexora_agent_runtime::runtime::run_from_env().await {
        tracing::error!(error = %error, "agent-runtime 异常终止");
        return std::process::ExitCode::FAILURE;
    }
    std::process::ExitCode::SUCCESS
}
