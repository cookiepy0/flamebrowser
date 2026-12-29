//! Gate S0 — autoverificação de plataforma.
//!
//! Deve ser executado dentro de um cgroup delegado, por exemplo:
//!
//! ```sh
//! systemd-run --user --scope --unit=flame-s0 -p Delegate=yes -- \
//!     ./target/debug/flame-s0-selftest
//! ```
//!
//! O teste cria a hierarquia (`flame-control.slice` / `flame-content.slice`),
//! abre `tab-1` com quota de 48 MiB, coloca nela um processo "topo" (sleeper)
//! e um "OOPIF" que tenta alocar 80 MiB; em paralelo mantém `tab-2` com outro
//! processo vivo. Critério S0: o OOM de `tab-1` mata a subárvore inteira
//! (topo + OOPIF), incrementa `oom_group_kill`, e o controlador e `tab-2`
//! continuam vivos. Sem fallback: se o cgroup não estiver delegado, sai com
//! erro de diagnóstico.

use flame_platform::cgroup::{prepare_in, SliceConfig};
use std::io::{BufRead, Write};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const MIB: u64 = 1024 * 1024;

fn child_sleeper() -> ! {
    // Fica parado até o pai fechar o stdin; não aloca nada.
    let stdin = std::io::stdin();
    let mut s = String::new();
    let _ = stdin.lock().read_line(&mut s);
    loop {
        std::thread::sleep(Duration::from_secs(3600));
    }
}

fn child_hog(mb: u64) -> ! {
    // Espera o handshake do pai antes de alocar, para já estar no cgroup.
    let stdin = std::io::stdin();
    let mut s = String::new();
    let _ = stdin.lock().read_line(&mut s);
    let bytes = (mb * MIB) as usize;
    let mut buf = vec![0u8; bytes];
    // Toca cada página para forçar a contabilização anônima no cgroup.
    let mut i = 0usize;
    while i < bytes {
        buf[i] = 1;
        i += 4096;
    }
    // Se sobreviver (não deveria), segura a memória.
    eprintln!("hog sobreviveu com {} MiB (inesperado)", mb);
    std::hint::black_box(&buf);
    loop {
        std::thread::sleep(Duration::from_secs(3600));
    }
}

fn spawn_helper(args: &[&str]) -> std::io::Result<Child> {
    let exe = std::env::current_exe()?;
    Command::new(exe)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .spawn()
}

fn try_reap(child: &mut Child) -> bool {
    match child.try_wait() {
        Ok(Some(_)) => true,
        _ => false,
    }
}

fn fail(msg: &str) -> ! {
    eprintln!("S0 FALHOU: {msg}");
    std::process::exit(1);
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() >= 2 && args[1] == "--child-sleeper" {
        child_sleeper();
    }
    if args.len() >= 3 && args[1] == "--child-hog" {
        let mb: u64 = args[2].parse().unwrap_or(64);
        child_hog(mb);
    }

    let root = match std::env::var("FLAME_CGROUP_ROOT") {
        Ok(p) if !p.is_empty() => std::path::PathBuf::from(p),
        _ => match flame_platform::cgroup::current_cgroup_dir() {
            Ok(p) => p,
            Err(e) => fail(&format!("cgroup v2 indisponível: {e}")),
        },
    };
    println!("[S0] cgroup raiz: {}", root.display());

    let mut cfg = SliceConfig::default();
    cfg.control_max = 96 * MIB;
    cfg.control_min = 32 * MIB;
    cfg.content_max = 192 * MIB;
    cfg.content_high = 160 * MIB;
    cfg.guard_bytes = 32 * MIB;
    cfg.max_tabs = 2;
    cfg.tab_quota = 80 * MIB;
    let mgr = match prepare_in(&root, cfg) {
        Ok(m) => m,
        Err(e) => fail(&format!("prepare_in: {e}")),
    };
    println!(
        "[S0] slices criados: controle={} conteudo={} quota/aba={} MiB",
        mgr.control_dir().display(),
        mgr.content_dir().display(),
        mgr.tab_quota() / MIB
    );

    // tab-1: quota 48 MiB (menor que a quota do pool de 80 MiB).
    if let Err(e) = mgr.create_tab_with_quota(1, 48 * MIB) {
        fail(&format!("create_tab(1): {e}"));
    }
    if let Err(e) = mgr.create_tab_with_quota(2, 24 * MIB) {
        fail(&format!("create_tab(2): {e}"));
    }

    // tab-2: sleeper que deve sobreviver ao OOM da tab-1.
    let mut tab2_child = match spawn_helper(&["--child-sleeper"]) {
        Ok(c) => c,
        Err(e) => fail(&format!("spawn tab2 sleeper: {e}")),
    };
    if let Err(e) = mgr.attach(2, tab2_child.id()) {
        fail(&format!("attach tab2: {e}"));
    }

    // tab-1: topo (sleeper) + OOPIF (hog 80 MiB > quota 48 MiB).
    let mut top = match spawn_helper(&["--child-sleeper"]) {
        Ok(c) => c,
        Err(e) => fail(&format!("spawn tab1 topo: {e}")),
    };
    let mut oopif = match spawn_helper(&["--child-hog", "80"]) {
        Ok(c) => c,
        Err(e) => fail(&format!("spawn tab1 oopif: {e}")),
    };
    if let Err(e) = mgr.attach(1, top.id()) {
        fail(&format!("attach top: {e}"));
    }
    if let Err(e) = mgr.attach(1, oopif.id()) {
        fail(&format!("attach oopif: {e}"));
    }
    let tab1_pids = mgr.tab_pids(1).unwrap_or_default();
    println!("[S0] tab-1 pids antes do OOM: {tab1_pids:?}");
    if tab1_pids.len() != 2 {
        fail("tab-1 não contém topo + OOPIF");
    }

    // Dispara o hog e espera o OOM group.
    if let Some(stdin) = oopif.stdin.as_mut() {
        let _ = stdin.write_all(b"go\n");
        let _ = stdin.flush();
    }
    let start = Instant::now();
    let mut killed = false;
    while start.elapsed() < Duration::from_secs(10) {
        let stats = mgr.stats(1).unwrap_or_default();
        if stats.oom_group_kill > 0 && try_reap(&mut top) && try_reap(&mut oopif) {
            println!(
                "[S0] OOM group em {} ms: oom_group_kill={} oom_kill={} pids={}",
                start.elapsed().as_millis(),
                stats.oom_group_kill,
                stats.oom_kill,
                stats.pids_current
            );
            killed = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    if !killed {
        let stats = mgr.stats(1).unwrap_or_default();
        fail(&format!(
            "OOM group não matou a subárvore de tab-1 a tempo: {stats:?} top_alive={} oopif_alive={}",
            !try_reap(&mut top),
            !try_reap(&mut oopif)
        ));
    }
    // Confirma que ambos os processos da aba morreram.
    if !try_reap(&mut top) || !try_reap(&mut oopif) {
        fail("um dos processos de tab-1 sobreviveu");
    }
    // O controlador (este processo) está vivo por construção; tab-2 também.
    std::thread::sleep(Duration::from_millis(100));
    if try_reap(&mut tab2_child) {
        fail("tab-2 morreu junto com o OOM de tab-1");
    }
    let stats2 = mgr.stats(2).unwrap_or_default();
    if stats2.oom_kill > 0 || stats2.oom_group_kill > 0 {
        fail("tab-2 registrou OOM, não deveria");
    }
    let tab1_after = mgr.stats(1).unwrap_or_default();
    if tab1_after.pids_current != 0 {
        fail(&format!(
            "tab-1 ainda tem {} processos após OOM",
            tab1_after.pids_current
        ));
    }
    println!(
        "[S0] tab-2 viva (pids={}), controlador vivo, tab-1 vazia",
        stats2.pids_current
    );

    // Destrói as abas: cgroup.kill + remoção.
    if let Err(e) = mgr.destroy_tab(1) {
        fail(&format!("destroy_tab(1): {e}"));
    }
    if let Err(e) = mgr.destroy_tab(2) {
        fail(&format!("destroy_tab(2): {e}"));
    }
    // Garante que o sleeper de tab-2 foi coletado.
    let _ = tab2_child.wait();
    // Lê o que sobrou do stdout do filho de erro se houver.
    println!("S0 PASS: cgroup v2 delegado, OOM por subárvore, controlador/irmãs sobrevivem");
}
