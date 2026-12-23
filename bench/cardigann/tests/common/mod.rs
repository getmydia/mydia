use axum::Router;

/// Serves `router` on a free port of this machine, and gives its base URL.
pub async fn serve(router: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    base
}

pub const HASH: &str = "0123456789abcdef0123456789abcdef01234567";
