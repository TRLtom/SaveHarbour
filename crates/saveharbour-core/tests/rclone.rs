//! The rclone driver against a stand-in for rclone's rc API, in this process and
//! on loopback. No rclone and no network are needed.
#![cfg(feature = "remote")]

mod common;
use common::backend::*;
use saveharbour_core::Error;
use saveharbour_core::backend::rclone::{Endpoint, RcloneBackend};
use saveharbour_core::backend::*;
use saveharbour_core::config::{BackendConfig, BackendKind};
use saveharbour_core::credentials::Credentials;
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct Rc {
    objects: Mutex<BTreeMap<String, Vec<u8>>>,
    log: Mutex<Vec<String>>,
    /// Operation to fail, with the message.
    fail: Mutex<VecDeque<(&'static str, &'static str)>>,
    /// Answer downloads with fewer bytes than announced.
    cut: Mutex<bool>,
}

struct Request {
    path: String,
    query: BTreeMap<String, String>,
    auth: String,
    body: Vec<u8>,
}

fn decode(s: &str) -> String {
    let mut out = Vec::new();
    let mut b = s.bytes();
    while let Some(c) = b.next() {
        if c == b'%' {
            let hex = [b.next().unwrap(), b.next().unwrap()];
            out.push(u8::from_str_radix(std::str::from_utf8(&hex).unwrap(), 16).unwrap());
        } else {
            out.push(c);
        }
    }
    String::from_utf8(out).unwrap()
}

fn read_request(s: &TcpStream) -> Option<Request> {
    let mut r = BufReader::new(s);
    let mut line = String::new();
    r.read_line(&mut line).ok()?;
    let target = line.split(' ').nth(1)?.to_owned();
    let (mut length, mut auth) = (0, String::new());
    loop {
        let mut h = String::new();
        r.read_line(&mut h).ok()?;
        let Some((name, value)) = h.trim().split_once(": ") else { break };
        match name.to_lowercase().as_str() {
            "content-length" => length = value.parse().ok()?,
            "authorization" => value.clone_into(&mut auth),
            _ => {}
        }
    }
    let mut body = vec![0; length];
    r.read_exact(&mut body).ok()?;
    let (path, query) = target.split_once('?').unwrap_or((&target, ""));
    let query = query.split('&').filter_map(|p| p.split_once('='));
    let query = query.map(|(k, v)| (decode(k), decode(v))).collect();
    Some(Request { path: decode(path), query, auth, body })
}

/// `remote:root` + path, with connection-string options cut off.
fn join(fs: &str, path: &str) -> String {
    let (remote, root) = fs.split_once(':').unwrap();
    assert!(remote.split(',').next() == Some("saveharbour"), "{fs}");
    [root, path].iter().filter(|p| !p.is_empty()).copied().collect::<Vec<_>>().join("/")
}

type Reply = Result<Value, (u16, String)>;

impl Rc {
    fn serve(self: Arc<Self>) -> u16 {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for s in l.incoming().flatten() {
                let rc = self.clone();
                std::thread::spawn(move || rc.answer(s));
            }
        });
        port
    }

    fn answer(&self, mut s: TcpStream) {
        let Some(req) = read_request(&s) else { return };
        let (mut status, mut body) = (200, Vec::new());
        let failure = {
            let mut f = self.fail.lock().unwrap();
            let hit = f.front().is_some_and(|(op, _)| req.path.contains(op));
            if hit { f.pop_front() } else { None }
        };
        self.log.lock().unwrap().push(req.path.clone());
        let reply = if req.auth != "Basic dTpw" {
            Err((401, "unauthorized".to_owned()))
        } else if let Some((_, msg)) = failure {
            Err((500, msg.to_owned()))
        } else if let Some(rest) = req.path.strip_prefix("/[") {
            let (fs, path) = rest.split_once("]/").unwrap();
            match self.objects.lock().unwrap().get(&join(fs, path)) {
                Some(b) => {
                    body.clone_from(b);
                    Ok(Value::Null)
                }
                None => Err((404, "object not found".to_owned())),
            }
        } else {
            self.operate(&req).inspect(|v| body = v.to_string().into_bytes())
        };
        if let Err((code, msg)) = reply {
            status = code;
            body = json!({ "error": msg, "status": code }).to_string().into_bytes();
        }
        let length = body.len();
        if *self.cut.lock().unwrap() && req.path.starts_with("/[") {
            body.truncate(length / 2);
        }
        let head =
            format!("HTTP/1.1 {status} X\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n");
        let _ = s.write_all(head.as_bytes()).and_then(|()| s.write_all(&body));
    }

    fn operate(&self, req: &Request) -> Reply {
        let mut objects = self.objects.lock().unwrap();
        let not_found = || (404, "object not found".to_owned());
        if req.path == "/operations/uploadfile" {
            let text = &req.body;
            let find = |from: usize, needle: &[u8]| {
                from + text[from..].windows(needle.len()).position(|w| w == needle).unwrap()
            };
            let boundary = text[..find(0, b"\r\n")].to_vec();
            let name_at = find(0, b"filename=\"") + 10;
            let name = String::from_utf8(text[name_at..find(name_at, b"\"")].to_vec()).unwrap();
            let start = find(0, b"\r\n\r\n") + 4;
            let end = text.len() - boundary.len() - 6;
            assert!(text[end..].starts_with(b"\r\n--"));
            let dir = join(&req.query["fs"], &req.query["remote"]);
            let path = if dir.is_empty() { name } else { format!("{dir}/{name}") };
            objects.insert(path, text[start..end].to_vec());
            return Ok(json!({}));
        }
        let p: Value = serde_json::from_slice(&req.body).unwrap();
        let str = |k: &str| p[k].as_str().unwrap_or_else(|| panic!("{k} in {p}")).to_owned();
        let item = |path: &str, b: &[u8]| {
            json!({ "Path": path, "Name": "x", "Size": b.len(), "IsDir": false,
                    "ModTime": "2026-11-25T13:00:00.000000000+01:00" })
        };
        match req.path.as_str() {
            "/rc/noopauth" => Ok(p),
            "/operations/stat" => {
                let found = objects.get(&join(&str("fs"), &str("remote")));
                Ok(json!({ "item": found.map(|b| item(&str("remote"), b)) }))
            }
            "/operations/list" => {
                let base = join(&str("fs"), "");
                let dir = join(&str("fs"), &str("remote"));
                let inside = |k: &str, d: &str| d.is_empty() || k.starts_with(&format!("{d}/"));
                let list: Vec<_> = objects
                    .iter()
                    .filter(|(k, _)| inside(k, &dir))
                    .map(|(k, b)| item(k.strip_prefix(&base).unwrap().trim_start_matches('/'), b))
                    .collect();
                match list.is_empty() {
                    true => Err((404, "error in ListJSON: directory not found".into())),
                    false => Ok(json!({ "list": list })),
                }
            }
            "/operations/deletefile" => {
                let k = join(&str("fs"), &str("remote"));
                objects.remove(&k).map(|_| json!({})).ok_or_else(not_found)
            }
            "/operations/movefile" => {
                let b = objects
                    .remove(&join(&str("srcFs"), &str("srcRemote")))
                    .ok_or_else(not_found)?;
                objects.insert(join(&str("dstFs"), &str("dstRemote")), b);
                Ok(json!({}))
            }
            "/operations/copyfile" => {
                let src = std::path::Path::new(&str("srcFs")).join(str("srcRemote"));
                let b = std::fs::read(src).map_err(|_| not_found())?;
                objects.insert(join(&str("dstFs"), &str("dstRemote")), b);
                Ok(json!({}))
            }
            other => panic!("unknown operation {other}"),
        }
    }
}

fn config(kind: BackendKind) -> (BackendConfig, Credentials) {
    let config = BackendConfig {
        kind,
        endpoint: Some("https://example.invalid/dav".into()),
        bucket: Some("bucket".into()),
        prefix: Some("/deep/prefix/".into()),
        credential_ref: Some("x".into()),
        ..Default::default()
    };
    let secret = || "hunter2".to_owned().into();
    let credentials = match kind {
        BackendKind::S3 => {
            Credentials::S3 { access_key_id: "AK".into(), secret_access_key: secret() }
        }
        _ => Credentials::Webdav { user: "tom".into(), password: secret() },
    };
    (config, credentials)
}

fn backend_on(port: u16, kind: BackendKind, pass: &str) -> RcloneBackend {
    let (config, credentials) = config(kind);
    let (user, pass) = ("u".to_owned().into(), pass.to_owned().into());
    RcloneBackend::attach(&config, credentials, Endpoint::new(port, &user, &pass)).unwrap()
}

fn fixture(kind: BackendKind) -> (Arc<Rc>, RcloneBackend) {
    let rc = Arc::new(Rc::default());
    let backend = backend_on(rc.clone().serve(), kind, "p");
    (rc, backend)
}

const KINDS: [BackendKind; 2] = [BackendKind::Webdav, BackendKind::S3];

#[test]
fn rclone_conforms() {
    for kind in KINDS {
        let (rc, b) = fixture(kind);
        conformance(&b);
        let root = if kind == BackendKind::S3 { "bucket/deep/prefix/" } else { "deep/prefix/" };
        let objects = rc.objects.lock().unwrap();
        assert!(objects.keys().all(|k| k.starts_with(root) && !k.contains(".tmp-")));
    }
}

#[test]
fn webdav_uploads_then_moves_and_s3_puts_once() {
    let ops = |kind| {
        let (rc, b) = fixture(kind);
        b.put(&key("heads/a/d.json"), Body::Bytes(b"x")).unwrap();
        let log = rc.log.lock().unwrap();
        log.iter().filter(|o| *o != "/rc/noopauth").cloned().collect::<Vec<_>>()
    };
    let dav = ["/operations/uploadfile", "/operations/stat", "/operations/movefile"];
    assert_eq!(ops(BackendKind::Webdav), dav);
    assert_eq!(ops(BackendKind::S3), ["/operations/uploadfile"]);
}

#[test]
fn failed_move_keeps_the_old_object_and_removes_the_temp() {
    let (rc, b) = fixture(BackendKind::Webdav);
    b.put(&key("heads/a/d.json"), Body::Bytes(b"old")).unwrap();
    rc.fail.lock().unwrap().push_back(("movefile", "HTTP error 502 (502 Bad Gateway)"));
    let e = b.put(&key("heads/a/d.json"), Body::Bytes(b"new")).unwrap_err();
    assert!(matches!(e, Error::Backend { status: Some(502), .. }), "{e:?}");
    assert_eq!(read(&b, "heads/a/d.json").unwrap(), b"old");
    assert_eq!(rc.objects.lock().unwrap().len(), 1);
}

#[test]
fn backend_errors_are_told_apart_and_never_show_credentials() {
    for (msg, kind) in [
        ("HTTP error 401 (401 Unauthorized) hunter2", "credentials_rejected"),
        ("https response error StatusCode: 403 hunter2", "credentials_rejected"),
        ("HTTP error 507 (507 Insufficient Storage) hunter2", "quota_exceeded"),
        ("HTTP error 500 hunter2", "backend"),
        ("unexpected EOF hunter2", "backend"),
    ] {
        for b_kind in KINDS {
            let (rc, b) = fixture(b_kind);
            rc.fail.lock().unwrap().push_back(("list", msg));
            // Above all, never an empty list.
            let e = b.list("heads").unwrap_err();
            assert_eq!(e.kind(), kind, "{msg}");
            assert!(!format!("{e} {e:?}").contains("hunter2"), "{e:?}");
        }
    }
}

#[test]
fn cut_download_is_an_error() {
    let (rc, b) = fixture(BackendKind::S3);
    b.put(&key("a"), Body::Bytes(&[7; 100_000])).unwrap();
    *rc.cut.lock().unwrap() = true;
    let e = read(&b, "a").unwrap_err();
    assert_eq!(e.kind(), "backend", "{e:?}");
}

#[test]
fn probe_reports_server_time() {
    for kind in KINDS {
        let (_rc, b) = fixture(kind);
        let p = b.probe().unwrap();
        assert_eq!(p.server_time, Some(SERVER_TIME));
        assert_eq!(p.capabilities.atomic_replace, kind == BackendKind::S3);
    }
}

#[test]
fn a_foreign_or_dead_rc_is_unavailable() {
    let rc = Arc::new(Rc::default());
    let port = rc.serve();
    // Attached: each health check fails, so this includes the restart pauses.
    let e = backend_on(port, BackendKind::S3, "wrong").list("").unwrap_err();
    assert!(matches!(e, Error::BackendUnavailable(_)), "{e:?}");
}

#[test]
fn credentials_must_match_the_backend() {
    let (config_s3, _) = config(BackendKind::S3);
    let (_, dav) = config(BackendKind::Webdav);
    assert!(RcloneBackend::new(&config_s3, dav).is_err());
    let (_, s3) = config(BackendKind::S3);
    let incomplete = BackendConfig { bucket: None, ..config_s3 };
    assert!(RcloneBackend::new(&incomplete, s3).is_err());
}

/// Against a real rclone, which also serves the WebDAV share:
/// `cargo test --features remote --test rclone -- --ignored`
#[test]
#[ignore = "needs rclone"]
fn real_rclone_conforms() {
    struct Server(std::process::Child);
    impl Drop for Server {
        fn drop(&mut self) {
            let _ = (self.0.kill(), self.0.wait());
        }
    }
    let bin = saveharbour_core::backend::rclone::find().unwrap();
    let share = tempfile::tempdir().unwrap();
    let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let addr = format!("127.0.0.1:{port}");
    let _server = Server(
        std::process::Command::new(bin)
            .args(["serve", "webdav", "--config=", "--user", "tom", "--pass", "hunter2"])
            .args(["--addr", &addr])
            .arg(share.path())
            .spawn()
            .unwrap(),
    );
    for _ in 0..100 {
        if TcpStream::connect(&addr).is_ok() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let (mut c, credentials) = config(BackendKind::Webdav);
    c.endpoint = Some(format!("http://{addr}"));
    conformance(&RcloneBackend::new(&c, credentials).unwrap());
    let wrong = Credentials::Webdav { user: "tom".into(), password: "wrong".to_owned().into() };
    let e = RcloneBackend::new(&c, wrong).unwrap().probe().unwrap_err();
    assert!(matches!(e, Error::CredentialsRejected(_)), "{e:?}");
}
