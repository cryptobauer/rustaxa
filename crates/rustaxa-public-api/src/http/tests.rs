use super::*;
use crate::metrics::delivery::Endpoint;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;

const TIMEOUT: Duration = Duration::from_secs(3);
const WAIT_FOR_BODY: &[u8] =
    b"POST / HTTP/1.1\r\nHost: localhost\r\nExpect: 100-continue\r\nContent-Length: 1\r\n\r\n";

#[test]
fn http_requests_settle_after_flush_disconnect_and_shutdown() {
    for (service, endpoint) in [
        (Service::Rpc, Endpoint::RpcHttp),
        (Service::Graphql, Endpoint::GraphqlHttp),
    ] {
        let metrics = Arc::new(Metrics::default());
        let mut listener = bind(service, &metrics, Bytes::from_static(b"Sent"));

        let mut client = connect(listener.address());
        assert_request_metrics(&metrics, endpoint, 0, 0, 0);
        wait_for_body(&mut client);
        assert_request_metrics(&metrics, endpoint, 1, 0, 0);
        client.get_mut().write_all(b"x").unwrap();
        let mut reply = String::new();
        client.read_to_string(&mut reply).unwrap();
        assert!(reply.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(reply.ends_with("\r\n\r\nSent"));
        assert_request_metrics(&metrics, endpoint, 0, 0, 1);

        let mut client = connect(listener.address());
        wait_for_body(&mut client);
        assert_request_metrics(&metrics, endpoint, 1, 0, 1);
        reset(client);
        wait_until_unfinished(&metrics, endpoint, 1);
        assert_request_metrics(&metrics, endpoint, 0, 1, 1);

        let mut client = connect(listener.address());
        wait_for_body(&mut client);
        assert_request_metrics(&metrics, endpoint, 1, 1, 1);
        listener.stop();
        assert_request_metrics(&metrics, endpoint, 0, 2, 1);
    }
}

#[test]
fn http_partial_reply_lost_before_flush_is_unfinished() {
    let metrics = Arc::new(Metrics::default());
    let listener = bind(
        Service::Rpc,
        &metrics,
        Bytes::from(vec![0; 16 * 1024 * 1024]),
    );
    let mut client = connect(listener.address());
    socket2::SockRef::from(client.get_ref())
        .set_recv_buffer_size(4096)
        .unwrap();
    client
        .get_mut()
        .write_all(b"POST / HTTP/1.1\r\nHost: localhost\r\nContent-Length: 0\r\n\r\n")
        .unwrap();
    let mut status = String::new();
    client.read_line(&mut status).unwrap();
    assert_eq!(status, "HTTP/1.1 200 OK\r\n");
    assert_request_metrics(&metrics, Endpoint::RpcHttp, 1, 0, 0);
    reset(client);
    wait_until_unfinished(&metrics, Endpoint::RpcHttp, 1);
    assert_request_metrics(&metrics, Endpoint::RpcHttp, 0, 1, 0);
    drop(listener);
    assert_request_metrics(&metrics, Endpoint::RpcHttp, 0, 1, 0);
}

fn bind(service: Service, metrics: &Arc<Metrics>, body: Bytes) -> Listener {
    Listener::bind_service(
        "127.0.0.1:0".parse().unwrap(),
        1,
        service,
        Some(Arc::clone(metrics)),
        move |_, _| {
            std::future::ready(
                Response::builder()
                    .header(hyper::header::CONNECTION, "close")
                    .body(Full::new(body.clone()))
                    .unwrap(),
            )
        },
    )
    .unwrap()
}

fn connect(address: SocketAddr) -> BufReader<TcpStream> {
    let client = TcpStream::connect_timeout(&address, TIMEOUT).unwrap();
    client.set_read_timeout(Some(TIMEOUT)).unwrap();
    client.set_write_timeout(Some(TIMEOUT)).unwrap();
    BufReader::new(client)
}

fn wait_for_body(client: &mut BufReader<TcpStream>) {
    client.get_mut().write_all(WAIT_FOR_BODY).unwrap();
    let mut interim = [0; b"HTTP/1.1 100 Continue\r\n\r\n".len()];
    client.read_exact(&mut interim).unwrap();
    assert_eq!(&interim, b"HTTP/1.1 100 Continue\r\n\r\n");
}

fn reset(client: BufReader<TcpStream>) {
    socket2::SockRef::from(client.get_ref())
        .set_linger(Some(Duration::ZERO))
        .unwrap();
    drop(client);
}

fn wait_until_unfinished(metrics: &Metrics, endpoint: Endpoint, expected: u64) {
    let start = Instant::now();
    loop {
        let snapshot = metrics.delivery().request_lifecycle()[endpoint as usize];
        if snapshot.unfinished == expected && snapshot.in_flight == 0 {
            break;
        }
        assert!(start.elapsed() < TIMEOUT);
        thread::sleep(Duration::from_millis(1));
    }
}

fn assert_request_metrics(
    metrics: &Metrics,
    endpoint: Endpoint,
    in_flight: u64,
    unfinished: u64,
    complete: u64,
) {
    let labels = endpoint.labels();
    let scrape = metrics.scrape();
    for expected in [
        format!("rustaxa_api_requests_in_flight{{{labels}}} {in_flight}"),
        format!("rustaxa_api_requests_unfinished_total{{{labels}}} {unfinished}"),
        format!("rustaxa_api_requests_total{{{labels},outcome=\"success\"}} {complete}"),
    ] {
        assert!(scrape.lines().any(|line| line == expected), "{expected}");
    }
}

#[test]
#[ignore = "requires a TCP listen queue of at least 512 entries and 2048 file descriptors"]
fn rpc_accepts_a_burst_while_the_worker_waits_for_publication() {
    use std::sync::mpsc;

    let (started, waiting) = mpsc::channel();
    let (release, resume) = mpsc::channel();
    let resume = Mutex::new(resume);
    let listener = Listener::bind_service(
        "127.0.0.1:0".parse().unwrap(),
        1,
        Service::Rpc,
        None,
        move |_, _| {
            started.send(()).unwrap();
            resume.lock().unwrap().recv_timeout(TIMEOUT).unwrap();
            std::future::ready(
                Response::builder()
                    .header(hyper::header::CONNECTION, "close")
                    .body(Full::new(Bytes::from_static(b"Sent")))
                    .unwrap(),
            )
        },
    )
    .unwrap();
    let address = listener.address();
    let mut client = connect(address);
    client
        .get_mut()
        .write_all(b"POST / HTTP/1.1\r\nHost: localhost\r\nContent-Length: 0\r\n\r\n")
        .unwrap();
    waiting.recv_timeout(TIMEOUT).unwrap();
    let pending = (0..512)
        .map(|_| TcpStream::connect_timeout(&address, Duration::from_millis(200)))
        .collect::<io::Result<Vec<_>>>();
    release.send(()).unwrap();
    let mut reply = String::new();
    client.read_to_string(&mut reply).unwrap();
    assert!(reply.ends_with("\r\n\r\nSent"));
    assert_eq!(pending.unwrap().len(), 512);
}

#[test]
fn blocked_rpc_dispatch_keeps_http_responsive_and_limits_concurrency() {
    let (started, calls) = std::sync::mpsc::channel();
    let (release, resume) = std::sync::mpsc::channel();
    let resume = Mutex::new(resume);
    let listener = Listener::bind_service(
        "127.0.0.1:0".parse().unwrap(),
        1,
        Service::Rpc,
        None,
        move |request, _| {
            started.send(request.body().clone()).unwrap();
            if request.body().is_empty() {
                let _ = resume.lock().unwrap().recv_timeout(TIMEOUT * 2);
            }
            std::future::ready(Response::new(Full::default()))
        },
    )
    .unwrap();
    let mut first = connect(listener.address());
    first
        .get_mut()
        .write_all(b"POST / HTTP/1.1\r\nHost: localhost\r\nContent-Length: 0\r\n\r\n")
        .unwrap();
    assert!(calls.recv_timeout(TIMEOUT).unwrap().is_empty());

    let mut next = connect(listener.address());
    wait_for_body(&mut next);
    next.get_mut().write_all(b"x").unwrap();
    assert!(calls.recv_timeout(Duration::from_millis(100)).is_err());
    release.send(()).unwrap();
    assert_eq!(calls.recv_timeout(TIMEOUT).unwrap(), "x");
}
