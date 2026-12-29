use flame_platform::protocol::{launch, LaunchRequest};
use std::fs;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct ZygoteGuard {
    child: Child,
    socket: PathBuf,
    dir: PathBuf,
}

impl Drop for ZygoteGuard {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn start_zygote(tag: &str) -> ZygoteGuard {
    let dir = std::env::temp_dir().join(format!(
        "flame-zygote-test-{}-{tag}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&dir).unwrap();
    let socket = dir.join("zygote.sock");
    let bin = env!("CARGO_BIN_EXE_flame-zygote");
    let child = Command::new(bin)
        .arg(&socket)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn zygote");
    let start = Instant::now();
    while !socket.exists() {
        if start.elapsed() > Duration::from_secs(5) {
            panic!("zygote não criou o socket");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    ZygoteGuard { child, socket, dir }
}

#[test]
fn zygote_launches_sandboxed_child() {
    let z = start_zygote("sandbox");
    let out = z.dir.join("out.txt");
    let script = format!(
        "echo ZYGOTE_OK > '{o}'; cat /proc/self/status | grep -E '^(Seccomp|NoNewPrivs):' >> '{o}'; \
         if unshare -Ur true 2>/dev/null; then echo UNSHARE_ESCAPED >> '{o}'; else echo UNSHARE_BLOCKED >> '{o}'; fi; \
         echo CAPS=$(grep '^CapEff:' /proc/self/status) >> '{o}'",
        o = out.display()
    );
    let resp = launch(
        &z.socket,
        &LaunchRequest {
            exe: "/bin/sh".into(),
            args: vec!["sh".into(), "-c".into(), script],
            cgroup: None,
        },
    )
    .expect("launch request");
    assert!(resp.ok, "lançamento falhou: {}", resp.message);
    assert!(resp.pid > 0);

    let start = Instant::now();
    let text = loop {
        if let Ok(t) = fs::read_to_string(&out) {
            if t.contains("CAPS=") {
                break t;
            }
        }
        if start.elapsed() > Duration::from_secs(5) {
            panic!("filho do zygote não terminou de escrever");
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    assert!(text.contains("ZYGOTE_OK"), "saída: {text}");
    assert!(text.contains("Seccomp:\t2"), "seccomp não ativo: {text}");
    assert!(
        text.contains("NoNewPrivs:\t1"),
        "no_new_privs ausente: {text}"
    );
    assert!(
        text.contains("UNSHARE_BLOCKED"),
        "unshare não foi bloqueado: {text}"
    );
    // Mesmo uid do host, mas em user namespace próprio (caps no namespace).
    assert!(text.contains("CAPS="), "saída incompleta: {text}");
}

#[test]
fn zygote_rejects_bad_requests() {
    let z = start_zygote("badreq");
    let resp = launch(
        &z.socket,
        &LaunchRequest {
            exe: "relative/path".into(),
            args: vec![],
            cgroup: None,
        },
    )
    .expect("conexão");
    assert!(!resp.ok);
    assert_eq!(resp.pid, 0);

    let resp = launch(
        &z.socket,
        &LaunchRequest {
            exe: "/bin/true".into(),
            args: vec![],
            cgroup: Some("/tmp/nao-eh-cgroup".into()),
        },
    )
    .expect("conexão");
    assert!(!resp.ok);

    let resp = launch(
        &z.socket,
        &LaunchRequest {
            exe: "/bin/true".into(),
            args: vec![],
            cgroup: None,
        },
    )
    .expect("conexão");
    assert!(resp.ok, "zygote deveria continuar vivo: {}", resp.message);
}
