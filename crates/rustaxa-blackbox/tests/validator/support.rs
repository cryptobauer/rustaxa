use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddrV4, TcpStream};
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus};
use std::thread::sleep;
use std::time::{Duration, Instant};

pub const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/fixtures");
pub const REPO: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");

pub struct Run {
    pub daemon: PathBuf,
    pub work: PathBuf,
}

impl Run {
    pub fn isolated(name: &str, case: fn(&Self) -> Result<()>) -> Result<()> {
        let daemon =
            std::env::var_os("RUSTAXAD").context("Set RUSTAXAD to the release validator path")?;
        let daemon = fs::canonicalize(daemon)?;
        let network = fs::read_link("/proc/self/ns/net")?;
        let mounts = fs::read_link("/proc/self/ns/mnt")?;
        if let Some(work) = std::env::var_os("RUSTAXA_BLACKBOX_NAMESPACE") {
            ensure!(
                std::env::var_os("RUSTAXA_BLACKBOX_PARENT_NET").is_some_and(|ns| ns != network)
                    && std::env::var_os("RUSTAXA_BLACKBOX_PARENT_MNT")
                        .is_some_and(|ns| ns != mounts),
                "expected private network and mount namespaces"
            );
            let work = PathBuf::from(work);
            Self::configure_namespace(&work)?;
            return case(&Self { daemon, work });
        }
        let mut builder = tempfile::Builder::new();
        let prefix = format!("rustaxa-{name}-");
        builder.prefix(&prefix);
        let artifacts = std::env::var_os("RUSTAXA_BLACKBOX_ARTIFACTS")
            .context("Set RUSTAXA_BLACKBOX_ARTIFACTS to an existing private artifact directory")?;
        let temp = builder.tempdir_in(artifacts)?;
        let work = fs::canonicalize(temp.path())?;
        fs::set_permissions(&work, fs::Permissions::from_mode(0o700))?;
        let result = Command::new("unshare")
            .args([
                "--user",
                "--map-root-user",
                "--mount",
                "--net",
                "--fork",
                "--kill-child",
            ])
            .arg(std::env::current_exe()?)
            .args(["--exact", name, "--ignored", "--nocapture"])
            .env("RUSTAXAD", daemon)
            .env("RUSTAXA_BLACKBOX_NAMESPACE", &work)
            .env("RUSTAXA_BLACKBOX_PARENT_NET", network)
            .env("RUSTAXA_BLACKBOX_PARENT_MNT", mounts)
            .status();
        match result {
            Ok(status) if status.success() => Ok(()),
            result => bail!(
                "isolated test failed ({result:?}); private evidence: {}",
                temp.keep().display()
            ),
        }
    }

    fn configure_namespace(work: &Path) -> Result<()> {
        let socket = std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
        // SAFETY: Zero is valid for the interface name bytes and the flags field of the union.
        let mut request: libc::ifreq = unsafe { std::mem::zeroed() };
        request.ifr_name[0] = b'l' as _;
        request.ifr_name[1] = b'o' as _;
        // SAFETY: request is a Linux ifreq and remains valid for both ioctls.
        unsafe {
            if libc::ioctl(socket.as_raw_fd(), libc::SIOCGIFFLAGS, &mut request) < 0 {
                return Err(std::io::Error::last_os_error().into());
            }
            request.ifr_ifru.ifru_flags |= libc::IFF_UP as libc::c_short;
            if libc::ioctl(socket.as_raw_fd(), libc::SIOCSIFFLAGS, &request) < 0 {
                return Err(std::io::Error::last_os_error().into());
            }
        }
        let home = work.join("home");
        fs::create_dir_all(home.join(".rustaxa/data"))?;
        let passwd = work.join("passwd");
        // SAFETY: getuid takes no arguments and has no caller requirements.
        let uid = unsafe { libc::getuid() }.to_string();
        let mut content = String::new();
        for line in fs::read_to_string("/etc/passwd")?.lines() {
            let mut fields: Vec<_> = line.split(':').collect();
            if fields[2] == uid {
                fields[5] = home.to_str().context("private home must be UTF-8")?;
            }
            content.push_str(&fields.join(":"));
            content.push('\n');
        }
        fs::write(&passwd, content)?;
        mount(&[
            "--bind",
            passwd
                .to_str()
                .context("private passwd path must be UTF-8")?,
            "/etc/passwd",
        ])
    }

    pub fn command(&self, cwd: &Path, args: &[&str]) -> Command {
        let mut command = Command::new(&self.daemon);
        command.current_dir(cwd).args(args);
        command
    }

    pub fn invoke(
        &self,
        cwd: &Path,
        label: &str,
        args: &[&str],
        reject: Option<&str>,
    ) -> Result<String> {
        let mut node =
            Process::start(self.command(cwd, args), cwd.join(format!("{label}.stdout")))?;
        let status = node.wait(Duration::from_secs(30))?;
        let output = node.output()?;
        match reject {
            Some(marker) => ensure!(
                status.code().is_some_and(|code| code != 0)
                    && output.to_lowercase().contains(&marker.to_lowercase()),
                "{label}: expected refusal containing {marker:?}, got {status}; see {}",
                node.log.display()
            ),
            None => ensure!(
                status.success(),
                "{label}: {status}; see {}",
                node.log.display()
            ),
        }
        Ok(output)
    }

    pub fn seed(&self) -> Result<PathBuf> {
        let seed = fs::canonicalize(
            std::env::var_os("RUSTAXA_BLACKBOX_SEED")
                .context("Set RUSTAXA_BLACKBOX_SEED to a qualified height-four seed")?,
        )?;
        ensure!(
            !seed.starts_with(&self.work) && !self.work.starts_with(&seed),
            "seed and work directories overlap"
        );
        Ok(seed)
    }

    pub fn seeded_node(&self, name: &str) -> Result<PathBuf> {
        let seed = self.seed()?;
        let node = self.work.join(name);
        fs::create_dir(&node)?;
        for name in ["genesis.json", "wallet.json", "data/db"] {
            copy(&seed.join(name), &node.join(name))?;
        }
        let path = node.join("wallet.json");
        let mut wallet = read_json(&path)?;
        wallet["node_secret"] = json!("5".repeat(64));
        let fields = wallet.as_object_mut().context("wallet must be an object")?;
        fields.remove("node_address");
        fields.remove("node_public");
        write_json(&path, &wallet)?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
        fs::copy(
            operator_fixture("qualified_devnet.toml"),
            node.join("config.toml"),
        )?;
        Ok(node)
    }
}

pub fn mount(args: &[&str]) -> Result<()> {
    ensure!(
        Command::new("mount").args(args).status()?.success(),
        "mount {args:?} failed"
    );
    Ok(())
}

pub fn operator_fixture(name: &str) -> PathBuf {
    Path::new(FIXTURES).join("node_configuration").join(name)
}

fn copy(source: &Path, target: &Path) -> Result<()> {
    let kind = source.symlink_metadata()?.file_type();
    if kind.is_dir() {
        fs::create_dir_all(target)?;
        for entry in fs::read_dir(source)? {
            let entry = entry?;
            copy(&entry.path(), &target.join(entry.file_name()))?;
        }
    } else {
        ensure!(
            kind.is_file(),
            "unexpected fixture type: {}",
            source.display()
        );
        fs::copy(source, target)?;
    }
    Ok(())
}

pub fn read_json(path: &Path) -> Result<Value> {
    Ok(serde_json::from_reader(File::open(path)?)?)
}

pub fn write_json(path: &Path, value: &Value) -> Result<()> {
    Ok(serde_json::to_writer_pretty(File::create(path)?, value)?)
}

pub struct Process {
    child: Child,
    pub log: PathBuf,
}

impl Process {
    pub fn start(mut command: Command, log: PathBuf) -> Result<Self> {
        let file = File::create(&log)?;
        let child = command.stdout(file.try_clone()?).stderr(file).spawn()?;
        Ok(Self { child, log })
    }

    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    pub fn output(&self) -> Result<String> {
        Ok(String::from_utf8_lossy(&fs::read(&self.log)?).into_owned())
    }

    pub fn wait(&mut self, timeout: Duration) -> Result<ExitStatus> {
        poll(timeout, || self.child.try_wait().map_err(Into::into))
            .with_context(|| format!("waiting for validator; see {}", self.log.display()))
    }

    pub fn ready(&mut self, port: u16) -> Result<()> {
        poll(Duration::from_secs(30), || {
            ensure!(
                self.child.try_wait()?.is_none(),
                "validator exited; see {}",
                self.log.display()
            );
            Ok(rpc(port, "eth_blockNumber", json!([])).ok().map(|_| ()))
        })
    }

    pub fn stop(&mut self, graceful: bool) -> Result<()> {
        if self.child.try_wait()?.is_some() {
            return Ok(());
        }
        if graceful {
            // SAFETY: The child has not been reaped, so its PID still belongs to this process.
            let result = unsafe { libc::kill(self.pid() as libc::pid_t, libc::SIGTERM) };
            if result < 0 {
                return Err(std::io::Error::last_os_error().into());
            }
        } else {
            self.child.kill()?;
        }
        let status = self.wait(Duration::from_secs(20))?;
        ensure!(
            if graceful {
                status.success() || status.signal() == Some(libc::SIGTERM)
            } else {
                status.signal() == Some(libc::SIGKILL)
            },
            "unexpected shutdown status {status}"
        );
        Ok(())
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

pub fn poll<T>(timeout: Duration, mut probe: impl FnMut() -> Result<Option<T>>) -> Result<T> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(value) = probe()? {
            return Ok(value);
        }
        ensure!(
            Instant::now() < deadline,
            "condition timed out after {timeout:?}"
        );
        sleep(Duration::from_millis(150));
    }
}

pub fn connect(port: u16) -> Result<TcpStream> {
    let stream = TcpStream::connect_timeout(
        &SocketAddrV4::new(Ipv4Addr::LOCALHOST, port).into(),
        Duration::from_secs(2),
    )?;
    stream.set_read_timeout(Some(Duration::from_secs(3)))?;
    stream.set_write_timeout(Some(Duration::from_secs(3)))?;
    Ok(stream)
}

pub fn headers(stream: &mut impl BufRead) -> Result<(u16, Vec<String>)> {
    let mut line = String::new();
    stream.read_line(&mut line)?;
    let status = line
        .split_whitespace()
        .nth(1)
        .context("missing HTTP status")?
        .parse()?;
    let mut headers = Vec::new();
    loop {
        line.clear();
        ensure!(stream.read_line(&mut line)? != 0, "incomplete HTTP headers");
        if line == "\r\n" {
            break;
        }
        headers.push(line.trim().to_owned());
    }
    Ok((status, headers))
}

pub fn http(port: u16, method: &str, path: &str, body: &str) -> Result<(u16, Vec<u8>)> {
    let mut stream = connect(port)?;
    write!(
        stream,
        "{method} {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )?;
    let mut stream = BufReader::new(stream);
    let (status, fields) = headers(&mut stream)?;
    let mut body = Vec::new();
    if fields
        .iter()
        .any(|field| field.eq_ignore_ascii_case("transfer-encoding: chunked"))
    {
        loop {
            let mut size = String::new();
            stream.read_line(&mut size)?;
            let size = usize::from_str_radix(size.trim(), 16)?;
            if size == 0 {
                break;
            }
            let mut chunk = vec![0; size + 2];
            stream.read_exact(&mut chunk)?;
            body.extend_from_slice(&chunk[..size]);
        }
    } else if let Some(size) = fields.iter().find_map(|field| {
        let (name, value) = field.split_once(':')?;
        name.eq_ignore_ascii_case("content-length")
            .then_some(value.trim())
    }) {
        body.resize(size.parse()?, 0);
        stream.read_exact(&mut body)?;
    } else {
        stream.read_to_end(&mut body)?;
    }
    Ok((status, body))
}

pub fn request(method: &str, params: Value) -> Value {
    json!({"jsonrpc":"2.0","id":1,"method":method,"params":params})
}

pub fn rpc_result(method: &str, response: Value) -> Result<Value> {
    ensure!(
        response["id"] == 1 && response["jsonrpc"] == "2.0" && response.get("error").is_none(),
        "{method}: {response}"
    );
    response
        .get("result")
        .cloned()
        .with_context(|| format!("missing {method} result"))
}

pub fn rpc(port: u16, method: &str, params: Value) -> Result<Value> {
    let payload = request(method, params).to_string();
    poll(Duration::from_secs(8), || {
        let (status, body) = http(port, "POST", "/", &payload)?;
        ensure!(status == 200, "{method}: HTTP {status}");
        let response: Value = serde_json::from_slice(&body)?;
        if method != "eth_sendRawTransaction"
            && response["error"]["message"]
                .as_str()
                .is_some_and(|message| message.ends_with("storage read reservation unavailable"))
        {
            return Ok(None);
        }
        rpc_result(method, response).map(Some)
    })
    .with_context(|| format!("{method} on port {port}"))
}

pub fn json_output(output: &str) -> Result<Value> {
    let start = output.find('{').context("missing JSON output")?;
    serde_json::Deserializer::from_str(&output[start..])
        .into_iter()
        .next()
        .context("missing JSON object")?
        .map_err(Into::into)
}

pub fn snapshot(root: &Path) -> Result<Vec<(PathBuf, Vec<u8>)>> {
    let mut files = Vec::new();
    for item in fs::read_dir(root)? {
        let item = item?;
        if item.file_type()?.is_dir() {
            files.extend(snapshot(&item.path())?);
        } else if item.file_type()?.is_file() {
            files.push((item.path(), fs::read(item.path())?));
        }
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(files)
}
