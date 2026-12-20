mod rpc_benchmark;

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
    read_continue(client);
}

fn read_continue(client: &mut BufReader<TcpStream>) {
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

#[test]
fn rpc_reserves_large_uploads_before_reading_and_releases_on_disconnect() {
    let metrics = Arc::new(Metrics::default());
    let listener = bind(Service::Rpc, &metrics, Bytes::from_static(b"Sent"));
    let mut uploads = (0..rpc_limits::LARGE_BODIES)
        .map(|_| {
            let mut client = connect(listener.address());
            let header = format!(
                "POST / HTTP/1.1\r\nHost: localhost\r\nExpect: 100-continue\r\nContent-Length: {}\r\n\r\n",
                rpc_limits::SMALL_BODY + 1,
            );
            client.get_mut().write_all(header.as_bytes()).unwrap();
            read_continue(&mut client);
            client
        })
        .collect::<Vec<_>>();

    let mut chunked = connect(listener.address());
    chunked
        .get_mut()
        .write_all(b"POST / HTTP/1.1\r\nHost: localhost\r\nExpect: 100-continue\r\nTransfer-Encoding: chunked\r\n\r\n")
        .unwrap();
    assert_waiting(&mut chunked);

    let mut small = connect(listener.address());
    wait_for_body(&mut small);
    small.get_mut().write_all(b"x").unwrap();
    assert_response(&mut small, "200 OK");

    let mut oversize = connect(listener.address());
    let header = format!(
        "POST / HTTP/1.1\r\nHost: localhost\r\nExpect: 100-continue\r\nContent-Length: {}\r\n\r\n",
        REQUEST_LIMIT + 1,
    );
    oversize.get_mut().write_all(header.as_bytes()).unwrap();
    assert_response(&mut oversize, "413 Payload Too Large");

    reset(uploads.pop().unwrap());
    read_continue(&mut chunked);
    for _ in 0..32 {
        chunked.get_mut().write_all(b"1\r\nx\r\n").unwrap();
    }
    chunked.get_mut().write_all(b"0\r\n\r\n").unwrap();
    assert_response(&mut chunked, "200 OK");
}

#[test]
fn rpc_holds_reply_slots_until_write_or_disconnect() {
    let metrics = Arc::new(Metrics::default());
    let listener = bind(
        Service::Rpc,
        &metrics,
        Bytes::from(vec![0; 8 * 1024 * 1024]),
    );
    let mut readers = (0..rpc_limits::REPLIES)
        .map(|_| {
            let mut client = connect(listener.address());
            socket2::SockRef::from(client.get_ref())
                .set_recv_buffer_size(4096)
                .unwrap();
            client.get_mut().write_all(EMPTY_REQUEST).unwrap();
            let mut status = String::new();
            client.read_line(&mut status).unwrap();
            assert_eq!(status, "HTTP/1.1 200 OK\r\n");
            client
        })
        .collect::<Vec<_>>();
    let mut pending = connect(listener.address());
    pending.get_mut().write_all(EMPTY_REQUEST).unwrap();
    assert_waiting(&mut pending);
    reset(readers.pop().unwrap());
    let mut status = String::new();
    pending.read_line(&mut status).unwrap();
    assert_eq!(status, "HTTP/1.1 200 OK\r\n");
}

const EMPTY_REQUEST: &[u8] = b"POST / HTTP/1.1\r\nHost: localhost\r\nContent-Length: 0\r\n\r\n";

fn assert_response(client: &mut BufReader<TcpStream>, status: &str) {
    let mut response = String::new();
    client.read_to_string(&mut response).unwrap();
    assert!(
        response.starts_with(&format!("HTTP/1.1 {status}\r\n")),
        "{response}"
    );
}

fn assert_waiting(client: &mut BufReader<TcpStream>) {
    client
        .get_mut()
        .set_read_timeout(Some(Duration::from_millis(100)))
        .unwrap();
    let mut byte = [0];
    assert!(matches!(
        client.read(&mut byte).unwrap_err().kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
    ));
    client.get_mut().set_read_timeout(Some(TIMEOUT)).unwrap();
}

#[test]
fn rpc_connection_slots_open_after_upload_and_write_deadlines() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let socket = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    socket.set_nonblocking(true).unwrap();
    let address = socket.local_addr().unwrap();
    let listener = {
        let _entered = runtime.enter();
        TcpListener::from_std(socket).unwrap()
    };
    let (stop, stopped) = oneshot::channel();
    let mut limits = RpcLimits::new(1);
    limits.connections = 1;
    limits.io_timeout = Duration::from_secs(1);
    let server = runtime.spawn(serve(
        listener,
        stopped,
        Arc::new(|request: Request<Bytes>, _| {
            let body = if request.body().is_empty() {
                Bytes::from(vec![0; 8 * 1024 * 1024])
            } else {
                Bytes::new()
            };
            std::future::ready(Response::new(Full::new(body)))
        }),
        Some(Service::Rpc),
        None,
        None,
        Some(Arc::new(limits)),
    ));

    let mut first = connect(address);
    wait_for_body(&mut first);
    let mut pending = connect(address);
    pending.get_mut().write_all(WAIT_FOR_BODY).unwrap();
    assert_waiting(&mut pending);
    assert_response(&mut first, "408 Request Timeout");
    read_continue(&mut pending);
    pending.get_mut().write_all(b"x").unwrap();
    assert_response(&mut pending, "200 OK");

    let mut slow_reader = connect(address);
    socket2::SockRef::from(slow_reader.get_ref())
        .set_recv_buffer_size(4096)
        .unwrap();
    slow_reader.get_mut().write_all(EMPTY_REQUEST).unwrap();
    let mut status = String::new();
    slow_reader.read_line(&mut status).unwrap();
    assert_eq!(status, "HTTP/1.1 200 OK\r\n");
    let mut pending = connect(address);
    pending.get_mut().write_all(WAIT_FOR_BODY).unwrap();
    assert_waiting(&mut pending);
    read_continue(&mut pending);
    pending.get_mut().write_all(b"x").unwrap();
    assert_response(&mut pending, "200 OK");

    stop.send(()).unwrap();
    runtime.block_on(server).unwrap();
}

#[test]
fn rpc_accepts_the_body_limit_and_rejects_the_first_excess_byte() {
    let metrics = Arc::new(Metrics::default());
    let listener = bind(Service::Rpc, &metrics, Bytes::from_static(b"Sent"));
    let body = vec![b'x'; REQUEST_LIMIT + 1];
    for (length, status) in [
        (REQUEST_LIMIT, "200 OK"),
        (REQUEST_LIMIT + 1, "413 Payload Too Large"),
        (1, "200 OK"),
    ] {
        let mut client = connect(listener.address());
        let header =
            format!("POST / HTTP/1.1\r\nHost: localhost\r\nContent-Length: {length}\r\n\r\n",);
        client.get_mut().write_all(header.as_bytes()).unwrap();
        client.get_mut().write_all(&body[..length]).unwrap();
        assert_response(&mut client, status);
    }
}

#[test]
fn rpc_idle_sockets_leave_active_capacity_available() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let mut limits = RpcLimits::new(1);
        limits.active = tokio::sync::Semaphore::new(1);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let deadline = || tokio::time::Instant::now() + TIMEOUT;
        let short = || tokio::time::Instant::now() + Duration::from_millis(20);
        let idle = TcpStream::connect(address).unwrap();
        let (waiting, _) = listener.accept().await.unwrap();
        let mut first = std::pin::pin!(limits.begin_request(&waiting, deadline()));
        tokio::select! {
            biased;
            _ = &mut first => panic!("idle socket completed before any bytes arrived"),
            _ = std::future::ready(()) => {}
        }
        assert_eq!(limits.active.available_permits(), 1);
        let mut client = TcpStream::connect(address).unwrap();
        let (active, _) = listener.accept().await.unwrap();
        client.write_all(b"P").unwrap();
        let permit = limits.begin_request(&active, deadline()).await.unwrap();
        assert_eq!(limits.active.available_permits(), 0);
        assert!(limits.begin_request(&active, short()).await.is_none());
        drop(permit);
        let mut byte = [0];
        assert_eq!(active.try_read(&mut byte).unwrap(), 1);
        assert_eq!(byte, *b"P");
        drop(idle);
        assert!(first.await.is_none());
        assert_eq!(limits.active.available_permits(), 1);
        let _idle = TcpStream::connect(address).unwrap();
        let (waiting, _) = listener.accept().await.unwrap();
        assert!(limits.begin_request(&waiting, short()).await.is_none());
    });
}

#[test]
fn rpc_shutdown_releases_idle_partial_and_queued_connections() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let listener = runtime.block_on(async { TcpListener::bind("127.0.0.1:0").await.unwrap() });
    let address = listener.local_addr().unwrap();
    let (stop, stopped) = oneshot::channel();
    let mut limits = RpcLimits::new(1);
    limits.active = tokio::sync::Semaphore::new(1);
    let limits = Arc::new(limits);
    let server = runtime.spawn(serve(
        listener,
        stopped,
        Arc::new(|_, _| std::future::ready(Response::new(Full::new(Bytes::new())))),
        Some(Service::Rpc),
        None,
        None,
        Some(limits.clone()),
    ));
    let _idle = connect(address);
    let mut partial = connect(address);
    partial.get_mut().write_all(b"P").unwrap();
    assert_waiting(&mut partial);
    assert_eq!(limits.active.available_permits(), 0);
    let mut queued = connect(address);
    queued.get_mut().write_all(WAIT_FOR_BODY).unwrap();
    assert_waiting(&mut queued);
    reset(queued);
    let mut pending = connect(address);
    pending.get_mut().write_all(WAIT_FOR_BODY).unwrap();
    assert_waiting(&mut pending);
    stop.send(()).unwrap();
    runtime.block_on(async {
        tokio::time::timeout(TIMEOUT, server)
            .await
            .unwrap()
            .unwrap()
    });
    assert_eq!(limits.active.available_permits(), 1);
}
