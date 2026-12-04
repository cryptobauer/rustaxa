use super::*;
use crate::dashboard_service::DashboardService;
use http_body_util::BodyExt;
use std::{
    io::{Read, Write},
    net::{SocketAddr, TcpStream},
    sync::atomic::{AtomicBool, Ordering},
    thread,
};

fn path() -> String {
    format!(
        "/replay/trace/0x{}/0x{}/17",
        "ab".repeat(32),
        "cd".repeat(32)
    )
}

#[test]
fn parses_exact_replay_location() {
    let uri = path().parse().unwrap();
    assert_eq!(
        parse(&uri),
        Some((
            ReplayKey {
                block_hash: [0xab; 32],
                transaction_hash: [0xcd; 32],
                index: 17
            },
            ReplayKind::Trace,
        )),
    );
    for invalid in [
        path() + "?extra=1",
        path() + "/",
        path().replace("/17", "/4294967296"),
        path().replace("/17", "/+17"),
        path().replace(&"ab".repeat(32), "aa"),
    ] {
        assert!(parse(&invalid.parse().unwrap()).is_none(), "{invalid}");
    }
}

fn send(address: SocketAddr, instance: Option<&str>) -> TcpStream {
    let mut stream = TcpStream::connect(address).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(4)))
        .unwrap();
    write!(
        stream,
        "GET {} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n",
        path()
    )
    .unwrap();
    if let Some(instance) = instance {
        write!(stream, "x-rustaxa-instance: {instance}\r\n").unwrap();
    }
    write!(stream, "\r\n").unwrap();
    stream
}

fn response(mut stream: TcpStream) -> String {
    let mut text = String::new();
    stream.read_to_string(&mut text).unwrap();
    text
}

fn wait(flag: &AtomicBool) {
    let until = Instant::now() + Duration::from_secs(1);
    while !flag.load(Ordering::Acquire) {
        assert!(Instant::now() < until, "replay worker failed to signal");
        thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn socket_disconnect_cancels_work_and_admission_remains_bounded() {
    let active = Arc::new(AtomicBool::new(false));
    let cancelled = Arc::new(AtomicBool::new(false));
    let finish = Arc::new(AtomicBool::new(false));
    let service = DashboardService::bind(0, "current", |_| unreachable!(), {
        let (active, cancelled, finish) = (active.clone(), cancelled.clone(), finish.clone());
        move |_, _, keep_running| {
            if !active.swap(true, Ordering::AcqRel) {
                while keep_running() {
                    thread::sleep(Duration::from_millis(2));
                }
                cancelled.store(true, Ordering::Release);
                let until = Instant::now() + Duration::from_secs(2);
                while !finish.load(Ordering::Acquire) && Instant::now() < until {
                    thread::sleep(Duration::from_millis(2));
                }
                return Ok((ReplayStatus::Cancelled, Value::Null));
            }
            Ok((ReplayStatus::Complete, json!({"frames": []})))
        }
    })
    .unwrap();
    let address = service.address();
    let wrong = response(send(address, Some("earlier")));
    assert!(wrong.starts_with("HTTP/1.1 409") && wrong.contains("X-Rustaxa-Instance: current"));
    assert!(response(send(address, None)).starts_with("HTTP/1.1 400"));
    assert!(!active.load(Ordering::Acquire));

    let first = send(address, Some("current"));
    wait(&active);
    assert!(response(send(address, Some("current"))).starts_with("HTTP/1.1 503"));
    drop(first);
    wait(&cancelled);
    assert!(response(send(address, Some("current"))).starts_with("HTTP/1.1 503"));

    finish.store(true, Ordering::Release);
    let until = Instant::now() + Duration::from_secs(1);
    let final_reply = loop {
        let reply = response(send(address, Some("current")));
        if reply.starts_with("HTTP/1.1 200") {
            break reply;
        }
        assert!(Instant::now() < until, "{reply}");
        thread::sleep(Duration::from_millis(2));
    };
    assert!(final_reply.contains(r#""index":"17""#));
    assert!(final_reply.contains(r#""status":"complete""#));
}

#[tokio::test]
async fn execution_deadline_cancels_backend_even_with_client_connected() {
    let reader = ReplayReader::new(|_, _, keep_running| {
        while keep_running() {
            thread::sleep(Duration::from_millis(2));
        }
        Ok((ReplayStatus::Complete, json!({"frames": []})))
    });
    let started = Instant::now();
    let reply = reader.reply(&path().parse().unwrap()).await;
    let body = reply.into_body().collect().await.unwrap().to_bytes();
    assert!(started.elapsed() < WAIT_LIMIT);
    assert_eq!(body, r#"{"status":"cancelled","data":null}"#);
}
