#[tokio::main]
async fn main() -> anyhow::Result<()> {
    alphalabs_server::run_cli().await
}
