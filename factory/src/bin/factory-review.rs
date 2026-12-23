#[tokio::main]
async fn main() -> anyhow::Result<()> {
    software_factory::run_standalone().await
}
