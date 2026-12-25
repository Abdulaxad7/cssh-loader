use std::{net::Ipv4Addr, path::PathBuf};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "warn".into()),
        )
        .init();
    let port: u16 = match std::env::var("CSSH_PORT") {
        Ok(port) => port.parse()?,
        Err(_) => 7070,
    };
    let assets = std::env::var_os("CSSH_ASSETS").map_or_else(
        || PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../desktop/dist")),
        PathBuf::from,
    );
    anyhow::ensure!(
        assets.join("index.html").exists(),
        "The desktop is not built yet. Run ./run.sh, or `trunk build` in crates/desktop"
    );
    let known_hosts = std::env::var_os("CSSH_KNOWN_HOSTS")
        .map_or_else(cssh_gateway::ssh::default_known_hosts, PathBuf::from);
    let servers = cssh_gateway::servers::Store::new(
        std::env::var_os("CSSH_SERVERS").map(PathBuf::from),
        std::env::var_os("CSSH_SSH_CONFIG").map(PathBuf::from),
    );

    // Loopback only: whoever reaches this port can use the local ssh-agent.
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await?;
    let port = listener.local_addr()?.port();
    let token = cssh_gateway::http::random_token();
    println!("Open http://127.0.0.1:{port}/?token={token}");
    let app = cssh_gateway::http::router(port, token, assets, known_hosts, servers);
    axum::serve(listener, app).await?;
    Ok(())
}
