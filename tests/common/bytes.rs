//! Raw HTTP request helper for tests that send and receive binary bodies.
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

/// The status code and raw response body bytes of one HTTP request to `port`.
pub fn request_bytes(port: u16, method: &str, path: &str, body: &[u8]) -> (u16, Vec<u8>) {
    let mut stream = TcpStream::connect_timeout(
        &(std::net::Ipv4Addr::LOCALHOST, port).into(),
        Duration::from_secs(15),
    )
    .unwrap();
    let bound = Some(Duration::from_secs(15));
    stream.set_read_timeout(bound).unwrap();
    stream.set_write_timeout(bound).unwrap();
    write!(
        stream,
        "{method} {path} HTTP/1.1\r\nHost: rs3\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
        body.len()
    )
    .unwrap();
    stream.write_all(body).unwrap();
    let mut response = Vec::new();
    stream.read_to_end(&mut response).unwrap();
    let head_end = response
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|i| i + 4)
        .unwrap_or(response.len());
    let head = String::from_utf8_lossy(&response[..head_end]);
    let status = head.split(' ').nth(1).unwrap().parse().unwrap();
    (status, response[head_end..].to_vec())
}
