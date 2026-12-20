fn main() {
    // 控制台日志走 stderr，stdout 只保留 OpenAPI JSON 输出。
    let _log_guard = nexora::logging::init_stderr("openapi");
    println!("{}", nexora::api().1.to_pretty_json().unwrap());
}
