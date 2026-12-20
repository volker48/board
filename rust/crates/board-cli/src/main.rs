#[tokio::main]
async fn main() {
    let code = board_cli::run_from_env().await;
    if code != 0 {
        std::process::exit(code);
    }
}
