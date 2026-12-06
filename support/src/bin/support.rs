//! My side of remote support.
//!
//!   support serve                start the session (Cloudflare quick tunnel), print the tester's code
//!   support status               is the tester connected, and their PC's details
//!   support run [-t SECS] CMD    run PowerShell on the tester's PC ("-" reads it from stdin)
//!   support put LOCAL REMOTE     send a file (REMOTE relative = their %TEMP%\InputForgeSupport)
//!   support get REMOTE LOCAL     fetch a file
//!   support end                  end the session on both sides

use inputforge_support::*;
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Read};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

fn session_file() -> PathBuf {
    std::env::current_exe().unwrap().with_file_name("session.json")
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match args.first().map(String::as_str) {
        Some("serve") => serve(),
        Some("status") => status(),
        Some("run") => run(&args[1..]),
        Some("put") if args.len() == 3 => put(&args[1], &args[2]),
        Some("get") if args.len() == 3 => get(&args[1], &args[2]),
        Some("end") => end(),
        _ => {
            eprintln!("usage: support serve | status | run [-t SECS] CMD|- | put LOCAL REMOTE | get REMOTE LOCAL | end");
            2
        }
    };
    std::process::exit(code);
}

// ------------------------------------------------------------------ the server

#[derive(Default)]
struct State {
    queue: VecDeque<Value>,
    results: HashMap<u64, Value>,
    next_id: u64,
    last_seen: Option<Instant>,
    polling: usize,
    info: Value,
}

struct Shared {
    akey: Vec<u8>,
    ckey: Vec<u8>,
    st: Mutex<State>,
    cv: Condvar,
    stop: AtomicBool,
}

fn cloudflared() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    exe.ancestors().map(|d| d.join("bin").join("cloudflared.exe")).find(|p| p.exists())
}

fn serve() -> i32 {
    let server = match tiny_http::Server::http("127.0.0.1:0") {
        Ok(s) => s,
        Err(e) => {
            eprintln!("can't listen: {e}");
            return 1;
        }
    };
    let port = server.server_addr().to_ip().unwrap().port();
    let Some(cf) = cloudflared() else {
        eprintln!("cloudflared.exe not found (support\\bin)");
        return 1;
    };
    let mut tunnel: Child = match Command::new(cf)
        .args(["tunnel", "--no-autoupdate", "--url", &format!("http://127.0.0.1:{port}")])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            eprintln!("cloudflared: {e}");
            return 1;
        }
    };
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    let err = tunnel.stderr.take().unwrap();
    std::thread::spawn(move || {
        for line in BufReader::new(err).lines().map_while(Result::ok) {
            if let Some(i) = line.find("https://") {
                let url: String = line[i..].chars().take_while(|c| !c.is_whitespace() && *c != '|').collect();
                if url.contains("trycloudflare.com") {
                    let _ = tx.send(url);
                }
            }
        }
    });
    let Ok(url) = rx.recv_timeout(Duration::from_secs(60)) else {
        eprintln!("the tunnel didn't start");
        let _ = tunnel.kill();
        return 1;
    };
    let sh = Arc::new(Shared { akey: random_key(), ckey: random_key(), st: Mutex::new(State::default()), cv: Condvar::new(), stop: AtomicBool::new(false) });
    let code = make_code(&url, &sh.akey);
    let _ = std::fs::write(
        session_file(),
        json!({ "port": port, "ckey": B64.encode(&sh.ckey), "code": code, "url": url }).to_string(),
    );
    println!("tunnel: {url}");
    println!("code for the tester:\n{code}");
    while !sh.stop.load(Ordering::SeqCst) {
        match server.recv_timeout(Duration::from_millis(500)) {
            Ok(Some(rq)) => {
                let sh = sh.clone();
                std::thread::spawn(move || handle(rq, &sh));
            }
            Ok(None) => {}
            Err(e) => {
                eprintln!("server: {e}");
                break;
            }
        }
    }
    std::thread::sleep(Duration::from_secs(1));
    let _ = tunnel.kill();
    let _ = std::fs::remove_file(session_file());
    println!("session ended");
    0
}

fn header(rq: &tiny_http::Request, name: &str) -> String {
    rq.headers().iter().find(|h| h.field.as_str().as_str().eq_ignore_ascii_case(name)).map(|h| h.value.as_str().to_string()).unwrap_or_default()
}

fn handle(mut rq: tiny_http::Request, sh: &Shared) {
    let path = rq.url().split('?').next().unwrap_or("").to_string();
    let mut body = String::new();
    let _ = rq.as_reader().read_to_string(&mut body);
    if path == "/a/time" {
        let _ = rq.respond(tiny_http::Response::from_string(now().to_string()));
        return;
    }
    let key = if path.starts_with("/a/") {
        &sh.akey
    } else if path.starts_with("/c/") {
        &sh.ckey
    } else {
        let _ = rq.respond(tiny_http::Response::from_string("").with_status_code(404));
        return;
    };
    let ts: i64 = header(&rq, "X-Ts").parse().unwrap_or(0);
    if !verify(key, ts, &path, &body, &header(&rq, "X-Sig"), now()) {
        let _ = rq.respond(tiny_http::Response::from_string("").with_status_code(403));
        return;
    }
    let input: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
    let reply = match path.as_str() {
        "/a/hello" => {
            let mut st = sh.st.lock().unwrap();
            st.last_seen = Some(Instant::now());
            st.info = input;
            println!("tester connected: {}", st.info);
            json!({ "ok": true })
        }
        "/a/poll" => poll(sh),
        "/a/result" => {
            let id = input["id"].as_u64().unwrap_or(0);
            let mut st = sh.st.lock().unwrap();
            st.last_seen = Some(Instant::now());
            st.results.insert(id, input);
            sh.cv.notify_all();
            json!({ "ok": true })
        }
        "/c/job" => {
            let mut st = sh.st.lock().unwrap();
            st.next_id += 1;
            let id = st.next_id;
            let mut job = input;
            job["id"] = json!(id);
            st.queue.push_back(job);
            sh.cv.notify_all();
            json!({ "id": id })
        }
        "/c/wait" => {
            let id = input["id"].as_u64().unwrap_or(0);
            let until = Instant::now() + Duration::from_secs(POLL_SECS);
            let mut st = sh.st.lock().unwrap();
            loop {
                if let Some(r) = st.results.remove(&id) {
                    break r;
                }
                let left = until.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    break json!({ "pending": true });
                }
                st = sh.cv.wait_timeout(st, left).unwrap().0;
            }
        }
        "/c/status" => {
            let st = sh.st.lock().unwrap();
            let seen = st.last_seen.map(|t| t.elapsed().as_secs());
            json!({
                "connected": st.polling > 0 || seen.is_some_and(|s| s < 40),
                "seen_secs_ago": seen,
                "queued": st.queue.len(),
                "info": st.info,
            })
        }
        "/c/stop" => {
            sh.stop.store(true, Ordering::SeqCst);
            json!({ "ok": true })
        }
        _ => json!({ "error": "unknown" }),
    };
    let out = reply.to_string();
    let t = now();
    let resp = tiny_http::Response::from_string(out.clone())
        .with_header(tiny_http::Header::from_bytes("X-Ts", t.to_string()).unwrap())
        .with_header(tiny_http::Header::from_bytes("X-Sig", sign(key, t, &path, &out)).unwrap());
    let _ = rq.respond(resp);
}

/// The tester's agent waiting for work.
fn poll(sh: &Shared) -> Value {
    let until = Instant::now() + Duration::from_secs(POLL_SECS);
    let mut st = sh.st.lock().unwrap();
    st.polling += 1;
    st.last_seen = Some(Instant::now());
    let job = loop {
        if let Some(j) = st.queue.pop_front() {
            break j;
        }
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() || sh.stop.load(Ordering::SeqCst) {
            break json!({ "none": true });
        }
        st = sh.cv.wait_timeout(st, left.min(Duration::from_secs(1))).unwrap().0;
    };
    st.polling -= 1;
    st.last_seen = Some(Instant::now());
    job
}

// ------------------------------------------------------------------ the commands

struct Ctl {
    port: u64,
    key: Vec<u8>,
}

fn ctl() -> Option<Ctl> {
    let v: Value = serde_json::from_str(&std::fs::read_to_string(session_file()).ok()?).ok()?;
    Some(Ctl { port: v["port"].as_u64()?, key: B64.decode(v["ckey"].as_str()?).ok()? })
}

fn call(c: &Ctl, path: &str, body: &Value) -> Result<Value, String> {
    let body = body.to_string();
    let t = now();
    let resp = ureq::post(&format!("http://127.0.0.1:{}{path}", c.port))
        .timeout(Duration::from_secs(POLL_SECS + 30))
        .set("X-Ts", &t.to_string())
        .set("X-Sig", &sign(&c.key, t, path, &body))
        .send_string(&body)
        .map_err(|e| e.to_string())?;
    let (ts, sig) = (resp.header("X-Ts").unwrap_or("0").parse().unwrap_or(0), resp.header("X-Sig").unwrap_or("").to_string());
    let mut out = String::new();
    resp.into_reader().read_to_string(&mut out).map_err(|e| e.to_string())?;
    if !verify(&c.key, ts, path, &out, &sig, now()) {
        return Err("bad signature on the reply".into());
    }
    serde_json::from_str(&out).map_err(|e| e.to_string())
}

fn need() -> Option<Ctl> {
    let c = ctl();
    if c.is_none() {
        eprintln!("no session: start one with `support serve`");
    }
    c
}

fn status() -> i32 {
    let Some(c) = need() else { return 1 };
    match call(&c, "/c/status", &json!({})) {
        Ok(v) => {
            println!("{}", serde_json::to_string_pretty(&v).unwrap());
            0
        }
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

/// Queues a job and waits for its result.
fn job(c: &Ctl, job: Value, timeout: u64) -> Option<Value> {
    let id = match call(c, "/c/job", &job) {
        Ok(v) => v["id"].as_u64()?,
        Err(e) => {
            eprintln!("{e}");
            return None;
        }
    };
    let started = Instant::now();
    let mut warned = false;
    loop {
        match call(c, "/c/wait", &json!({ "id": id })) {
            Ok(v) if v.get("pending").is_none() => return Some(v),
            Ok(_) => {}
            Err(e) => eprintln!("{e}"),
        }
        if !warned && started.elapsed() > Duration::from_secs(30) {
            if let Ok(s) = call(c, "/c/status", &json!({})) {
                if s["connected"] != json!(true) {
                    eprintln!("(the tester isn't connected; the job waits for them)");
                }
            }
            warned = true;
        }
        if started.elapsed() > Duration::from_secs(timeout + 90) {
            eprintln!("gave up waiting for job {id}");
            return None;
        }
    }
}

fn run(args: &[String]) -> i32 {
    let mut timeout = 120u64;
    let mut rest = args;
    if rest.first().map(String::as_str) == Some("-t") && rest.len() > 1 {
        timeout = rest[1].parse().unwrap_or(120);
        rest = &rest[2..];
    }
    let mut cmd = rest.join(" ");
    if cmd == "-" {
        cmd.clear();
        let _ = std::io::stdin().read_to_string(&mut cmd);
    }
    if cmd.trim().is_empty() {
        eprintln!("nothing to run");
        return 2;
    }
    let Some(c) = need() else { return 1 };
    let Some(r) = job(&c, json!({ "kind": "run", "cmd": cmd, "timeout": timeout }), timeout) else { return 1 };
    print!("{}", r["out"].as_str().unwrap_or(""));
    let err = r["err"].as_str().unwrap_or("");
    if !err.is_empty() {
        eprint!("{err}");
    }
    if r["timed_out"] == json!(true) {
        eprintln!("(stopped after {timeout} s)");
    }
    r["code"].as_i64().unwrap_or(1) as i32
}

fn put(local: &str, remote: &str) -> i32 {
    let Some(c) = need() else { return 1 };
    let data = match std::fs::read(local) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("{local}: {e}");
            return 1;
        }
    };
    let Some(r) = job(&c, json!({ "kind": "put", "path": remote, "data": B64.encode(&data) }), 600) else { return 1 };
    if r["ok"] == json!(true) {
        println!("sent {} bytes to {}", data.len(), r["path"].as_str().unwrap_or(remote));
        0
    } else {
        eprintln!("{}", r["err"].as_str().unwrap_or("failed"));
        1
    }
}

fn get(remote: &str, local: &str) -> i32 {
    let Some(c) = need() else { return 1 };
    let Some(r) = job(&c, json!({ "kind": "get", "path": remote }), 600) else { return 1 };
    let Some(data) = r["data"].as_str().and_then(|d| B64.decode(d).ok()) else {
        eprintln!("{}", r["err"].as_str().unwrap_or("failed"));
        return 1;
    };
    match std::fs::write(local, &data) {
        Ok(()) => {
            println!("got {} bytes into {local}", data.len());
            0
        }
        Err(e) => {
            eprintln!("{local}: {e}");
            1
        }
    }
}

fn end() -> i32 {
    let Some(c) = need() else { return 1 };
    let _ = job(&c, json!({ "kind": "bye" }), 5);
    let _ = call(&c, "/c/stop", &json!({}));
    println!("ended");
    0
}
