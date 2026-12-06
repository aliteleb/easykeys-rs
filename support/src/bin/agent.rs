//! InputForge Support: the tester runs this (as administrator) and pastes the
//! session code. Everything the developer runs on this PC is shown in this
//! window as it happens. Closing the window ends the session; nothing is
//! installed and nothing starts again by itself.

#![allow(clippy::needless_return)]

use inputforge_support::*;
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const NO_WINDOW: u32 = 0x0800_0000;
const VERSION: &str = env!("CARGO_PKG_VERSION");

fn is_admin() -> bool {
    Command::new("net").arg("session").creation_flags(NO_WINDOW).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success())
}

fn pause() {
    println!("\nPress Enter to close.");
    let _ = std::io::stdin().read_line(&mut String::new());
}

fn work_dir() -> PathBuf {
    let d = std::env::temp_dir().join("InputForgeSupport");
    let _ = std::fs::create_dir_all(&d);
    d
}

fn resolve(p: &str) -> PathBuf {
    let p = PathBuf::from(p);
    if p.is_absolute() { p } else { work_dir().join(p) }
}

fn main() {
    let mut code = std::env::args().nth(1).unwrap_or_default();
    if !is_admin() && std::env::var_os("IFS_NO_ELEVATE").is_none() {
        // Ask Windows for administrator rights; the tester confirms.
        let me = std::env::current_exe().unwrap();
        let arg = if code.is_empty() { String::new() } else { format!(" -ArgumentList '{code}'") };
        let ok = Command::new("powershell")
            .args(["-NoProfile", "-Command", &format!("Start-Process -FilePath '{}' -Verb RunAs{arg}", me.display())])
            .creation_flags(NO_WINDOW)
            .status()
            .is_ok_and(|s| s.success());
        if ok {
            return;
        }
        println!("Not running as administrator: some checks won't work.\n");
    }
    println!("InputForge Support {VERSION}");
    println!("==========================");
    println!("The InputForge developer can run commands on this PC while this window is open.");
    println!("Every command appears below. Close this window at any time to end it.\n");
    if code.trim().is_empty() {
        print!("Paste the session code and press Enter: ");
        let _ = std::io::stdout().flush();
        let _ = std::io::stdin().read_line(&mut code);
    }
    let Some((url, key)) = read_code(&code) else {
        println!("That isn't a session code.");
        pause();
        return;
    };
    let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(POLL_SECS + 35)).build();
    let mut link = Link { agent, url, key, offset: 0 };
    // Our clock may be off; the developer's PC keeps the time. A new session
    // can take a minute to be reachable everywhere, so keep trying.
    println!("Connecting...");
    let mut tries = 0;
    loop {
        match link.agent.post(&format!("{}/a/time", link.url)).send_string("") {
            Ok(r) => {
                if let Some(t) = r.into_string().ok().and_then(|s| s.trim().parse::<i64>().ok()) {
                    link.offset = t - now();
                }
                break;
            }
            Err(e) => {
                tries += 1;
                if tries >= 40 {
                    println!("Can't reach the developer: {e}");
                    pause();
                    return;
                }
                std::thread::sleep(Duration::from_secs(3));
            }
        }
    }
    let info = json!({
        "agent": VERSION,
        "admin": is_admin(),
        "windows": powershell("(Get-CimInstance Win32_OperatingSystem | % { $_.Caption + ' ' + $_.Version })", 20).0.trim(),
        "work_dir": work_dir().display().to_string(),
    });
    if let Err(e) = link.call("/a/hello", &info) {
        println!("Can't connect: {e}");
        pause();
        return;
    }
    println!("Connected. Waiting for the developer...\n");
    let mut done: Vec<u64> = Vec::new();
    let mut fails = 0;
    loop {
        let job = match link.call("/a/poll", &json!({})) {
            Ok(j) => {
                fails = 0;
                j
            }
            Err(e) => {
                fails += 1;
                if fails == 1 || fails % 10 == 0 {
                    println!("(connection problem: {e}; retrying)");
                }
                if fails > 60 {
                    println!("The session is gone.");
                    pause();
                    return;
                }
                std::thread::sleep(Duration::from_secs(3));
                continue;
            }
        };
        if job.get("none").is_some() {
            continue;
        }
        let id = job["id"].as_u64().unwrap_or(0);
        if done.contains(&id) {
            continue;
        }
        done.push(id);
        let result = match job["kind"].as_str().unwrap_or("") {
            "run" => {
                let cmd = job["cmd"].as_str().unwrap_or("");
                let timeout = job["timeout"].as_u64().unwrap_or(120);
                println!("> {}", shorten(cmd, 400));
                let started = Instant::now();
                let (out, err, code, timed_out) = powershell(cmd, timeout);
                println!("  exit {code} in {:.1} s{}", started.elapsed().as_secs_f32(), if timed_out { " (stopped: took too long)" } else { "" });
                json!({ "id": id, "out": out, "err": err, "code": code, "timed_out": timed_out })
            }
            "put" => {
                let path = resolve(job["path"].as_str().unwrap_or("file"));
                println!("> receiving a file: {}", path.display());
                let r = job["data"].as_str().and_then(|d| B64.decode(d).ok()).ok_or("bad data".to_string()).and_then(|d| {
                    if let Some(p) = path.parent() {
                        let _ = std::fs::create_dir_all(p);
                    }
                    std::fs::write(&path, d).map_err(|e| e.to_string())
                });
                match r {
                    Ok(()) => json!({ "id": id, "ok": true, "path": path.display().to_string() }),
                    Err(e) => json!({ "id": id, "ok": false, "err": e }),
                }
            }
            "get" => {
                let path = resolve(job["path"].as_str().unwrap_or(""));
                println!("> sending a file to the developer: {}", path.display());
                match std::fs::read(&path) {
                    Ok(d) => json!({ "id": id, "ok": true, "data": B64.encode(d) }),
                    Err(e) => json!({ "id": id, "ok": false, "err": e.to_string() }),
                }
            }
            "bye" => {
                let _ = link.call("/a/result", &json!({ "id": id, "ok": true }));
                println!("\nThe developer ended the session. Thank you!");
                pause();
                return;
            }
            other => json!({ "id": id, "ok": false, "err": format!("unknown job {other}") }),
        };
        for _ in 0..5 {
            if link.call("/a/result", &result).is_ok() {
                break;
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    }
}

struct Link {
    agent: ureq::Agent,
    url: String,
    key: Vec<u8>,
    offset: i64,
}

impl Link {
    fn call(&self, path: &str, body: &Value) -> Result<Value, String> {
        let body = body.to_string();
        let t = now() + self.offset;
        let resp = self
            .agent
            .post(&format!("{}{path}", self.url))
            .set("X-Ts", &t.to_string())
            .set("X-Sig", &sign(&self.key, t, path, &body))
            .send_string(&body)
            .map_err(|e| e.to_string())?;
        let (ts, sig) = (resp.header("X-Ts").unwrap_or("0").parse().unwrap_or(0), resp.header("X-Sig").unwrap_or("").to_string());
        let mut out = String::new();
        resp.into_reader().read_to_string(&mut out).map_err(|e| e.to_string())?;
        // Only work signed with the session's secret is done.
        if !verify(&self.key, ts, path, &out, &sig, now() + self.offset) {
            return Err("a reply not from the developer was ignored".into());
        }
        serde_json::from_str(&out).map_err(|e| e.to_string())
    }
}

fn shorten(s: &str, n: usize) -> String {
    let one: String = s.replace("\r\n", "\n").lines().collect::<Vec<_>>().join(" ⏎ ");
    if one.chars().count() > n { one.chars().take(n).collect::<String>() + "…" } else { one }
}

/// Runs a PowerShell script: (stdout, stderr, exit code, stopped for taking too long).
fn powershell(script: &str, timeout: u64) -> (String, String, i32, bool) {
    let file = work_dir().join(format!("job-{}.ps1", std::process::id() as u64 * 1000 + (now() % 1000) as u64));
    let full = format!(
        "$ProgressPreference='SilentlyContinue'\r\n[Console]::OutputEncoding=[Text.Encoding]::UTF8\r\n$OutputEncoding=[Text.Encoding]::UTF8\r\nSet-Location '{}'\r\n{script}\r\n",
        work_dir().display()
    );
    let mut bytes = vec![0xEF, 0xBB, 0xBF];
    bytes.extend_from_slice(full.as_bytes());
    if let Err(e) = std::fs::write(&file, bytes) {
        return (String::new(), e.to_string(), -1, false);
    }
    let child = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(&file)
        .current_dir(work_dir())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(NO_WINDOW)
        .spawn();
    let mut child = match child {
        Ok(c) => c,
        Err(e) => return (String::new(), e.to_string(), -1, false),
    };
    let take = |r: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut r) = r {
                let _ = r.read_to_end(&mut buf);
            }
            buf.truncate(4 << 20);
            String::from_utf8_lossy(&buf).into_owned()
        })
    };
    let out = take(child.stdout.take().map(|r| Box::new(r) as Box<dyn Read + Send>));
    let err = take(child.stderr.take().map(|r| Box::new(r) as Box<dyn Read + Send>));
    let started = Instant::now();
    let mut timed_out = false;
    let code = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s.code().unwrap_or(-1),
            Ok(None) if started.elapsed() > Duration::from_secs(timeout) => {
                timed_out = true;
                let _ = Command::new("taskkill").args(["/T", "/F", "/PID", &child.id().to_string()]).creation_flags(NO_WINDOW).stdout(Stdio::null()).stderr(Stdio::null()).status();
                let _ = child.wait();
                break -1;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(_) => break -1,
        }
    };
    let _ = std::fs::remove_file(&file);
    (out.join().unwrap_or_default(), err.join().unwrap_or_default(), code, timed_out)
}
