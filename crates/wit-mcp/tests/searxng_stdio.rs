//! Native shipped search MCP uses a real stdio child and a bounded local
//! SearXNG-shaped HTTP fixture; no public search traffic.
use serde_json::json;
use std::{
    io::{Read, Write},
    net::TcpListener,
    time::{Duration, Instant},
};
use wit_core::mcp_host::{Registry, Server, call_selected_tool, list_tools};

#[tokio::test]
async fn native_search_mcp_stdio_contract() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    listener.set_nonblocking(true).unwrap();
    let fixture = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(40);
        let mut stream = loop {
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(e)
                    if e.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < deadline =>
                {
                    std::thread::sleep(Duration::from_millis(10))
                }
                Err(e) => panic!("search fixture accept: {e}"),
            }
        };
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut bytes = Vec::new();
        while !bytes.ends_with(b"\r\n\r\n") {
            let mut byte = [0];
            stream.read_exact(&mut byte).unwrap();
            bytes.push(byte[0]);
            assert!(bytes.len() < 8192);
        }
        let request = String::from_utf8(bytes).unwrap();
        let first = request.lines().next().unwrap();
        assert!(
            first.starts_with("GET /search?")
                && first.contains("q=fixture")
                && first.contains("format=json")
        );
        let body = r#"{"results":[{"title":"Fixture title","url":"https://example.org/evidence","content":"Synthetic search evidence"}]}"#;
        write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",body.len(),body).unwrap();
    });
    let mut registry = Registry::default();
    registry.servers.insert(
        "web-search-searxng".into(),
        Server {
            enabled: true,
            http: None,
            stdio_protocol: wit_core::mcp_host::StdioProtocol::Legacy,
            command: env!("CARGO_BIN_EXE_what-is-this-mcp").into(),
            args: vec!["--searxng".into(), format!("http://{address}/search")],
            env: vec![],
            cwd: None,
        },
    );
    let tools = list_tools(&registry, "web-search-searxng").await.unwrap();
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].name, "web_search");
    let result = call_selected_tool(
        &registry,
        "web-search-searxng",
        &tools[0],
        json!({"query":"fixture","limit":3}),
    )
    .await
    .unwrap();
    assert_ne!(result["isError"], true);
    assert!(result.to_string().contains("Synthetic search evidence"));
    fixture.join().unwrap();
}
