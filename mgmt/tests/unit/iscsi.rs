use super::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[tokio::test]
async fn health_accepts_only_complete_successful_version_replies() {
    for (response, ok) in [
        ("{\"version\":\"1\"}\n", true),
        ("{\"version\":\"1\"}", false),
        ("garbage\n", false),
        ("{}\n", false),
        ("{\"err\":\"busy\",\"version\":\"1\"}\n", false),
        ("{\"version\":\"2\"}\n", true),
    ] {
        let (client, mut daemon) = tokio::net::UnixStream::pair().unwrap();
        let serve = async {
            let mut request = [0; 10];
            daemon.read_exact(&mut request).await.unwrap();
            assert_eq!(&request, b"\"Version\"\n");
            daemon.write_all(response.as_bytes()).await.unwrap();
            daemon.shutdown().await.unwrap();
        };
        let (result, ()) = tokio::join!(check_version(client), serve);
        assert_eq!(result.is_ok(), ok, "{response}");
    }
}
