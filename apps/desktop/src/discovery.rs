//! LAN discovery: reply to explicit, versioned requests using the actual HTTP port.
use serde_json::{Value, json};
use tokio::net::UdpSocket;

pub const PORT: u16 = 10001;

fn reply(input: &[u8], port: u16, name: &str) -> Option<Vec<u8>> {
    let request: Value = serde_json::from_slice(input).ok()?;
    let nonce = request["nonce"].as_str()?;
    if request["service"] != "rife"
        || request["protocol"] != 1
        || nonce.is_empty()
        || nonce.len() > 64
    {
        return None;
    }
    serde_json::to_vec(&json!({"service":"rife", "protocol":1,
        "nonce":nonce, "name":name, "port":port}))
    .ok()
}

pub async fn start(bind: &str, http_port: u16) -> std::io::Result<()> {
    let socket = UdpSocket::bind((bind, PORT)).await?;
    let name = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "rife Desktop".into());
    tokio::spawn(serve(socket, http_port, name));
    Ok(())
}

async fn serve(socket: UdpSocket, http_port: u16, name: String) {
    let mut buffer = [0; 1024];
    while let Ok((length, peer)) = socket.recv_from(&mut buffer).await {
        if let Some(data) = reply(&buffer[..length], http_port, &name) {
            let _ = socket.send_to(&data, peer).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn discovery_round_trip_and_invalid_packets() {
        assert!(reply(b"invalid", 10000, "fixture").is_none());
        assert!(
            reply(
                br#"{"service":"other","protocol":1,"nonce":"test"}"#,
                10000,
                "fixture"
            )
            .is_none()
        );
        assert!(
            reply(
                br#"{"service":"rife","protocol":2,"nonce":"test"}"#,
                10000,
                "fixture"
            )
            .is_none()
        );
        let server = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let address = server.local_addr().unwrap();
        let worker = tokio::spawn(serve(server, 12345, "Living room PC".into()));
        let client = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        client
            .send_to(
                br#"{"service":"rife","protocol":1,"nonce":"test-123"}"#,
                address,
            )
            .await
            .unwrap();
        let mut buffer = [0; 1024];
        let (length, _) = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            client.recv_from(&mut buffer),
        )
        .await
        .unwrap()
        .unwrap();
        let result: Value = serde_json::from_slice(&buffer[..length]).unwrap();
        assert_eq!(result["port"], 12345);
        assert_eq!(result["nonce"], "test-123");
        assert_eq!(result["name"], "Living room PC");
        assert_eq!(result["protocol"], 1);
        worker.abort();
        println!(
            "DISCOVERY_VERIFIED udp_round_trip=true custom_http_port=12345 nonce=matched invalid_packets=ignored"
        );
    }
}
