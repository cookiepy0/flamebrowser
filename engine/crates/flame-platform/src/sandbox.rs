//! Preparação de sandbox para processos de conteúdo (filhos do zygote).
//!
//! Esta é a primeira camada, aplicada no filho antes do `exec`:
//! 1. `PR_SET_NO_NEW_PRIVS` — impede ganho de privilégio via setuid;
//! 2. namespaces próprios de usuário, rede, IPC e UTS (sem rede hospedeira,
//!    sem ver IPC/UTS do host; o mapeamento uid/gid é 1:1 com o uid real);
//! 3. filtro seccomp (deny-list) removendo syscalls de montagem, depuração,
//!    módulos de kernel, BPF, io_uring, namespace extra, etc.
//!
//! Limitações declaradas desta fatia: PID namespace e Landlock entram junto
//! com o protocolo de IPC do controlador (gate S3), quando o layout de fds do
//! conteúdo estiver fechado. O processo de conteúdo continua no mesmo uid do
//! host, portanto a defesa em profundidade real é cgroup + seccomp +
//! namespaces + TCB pequena; não se anuncia isolamento de nível Chromium.

use std::io;

/// Caminhos que o conteúdo pode precisar ler (bibliotecas, engine, fontes
/// locais). Mantido como referência para o Landlock futuro.
pub const READ_ONLY_PATHS: &[&str] = &["/usr", "/lib", "/lib64", "/etc/ld.so.cache", "/etc/fonts"];

fn last_errno() -> io::Error {
    io::Error::last_os_error()
}

/// Bloqueia os syscalls perigosos. Usa `SYS_*` da arquitetura atual; o crate
/// é x86-64/arm64 Linux. Em arquiteturas sem os números listados, os itens
/// são ignorados via cfg.
fn denied_syscalls() -> &'static [libc::c_long] {
    #[cfg(target_arch = "x86_64")]
    {
        &[
            libc::SYS_mount,
            libc::SYS_umount2,
            libc::SYS_pivot_root,
            libc::SYS_chroot,
            libc::SYS_ptrace,
            libc::SYS_process_vm_readv,
            libc::SYS_process_vm_writev,
            libc::SYS_bpf,
            libc::SYS_kexec_load,
            libc::SYS_kexec_file_load,
            libc::SYS_init_module,
            libc::SYS_finit_module,
            libc::SYS_delete_module,
            libc::SYS_perf_event_open,
            libc::SYS_keyctl,
            libc::SYS_add_key,
            libc::SYS_request_key,
            libc::SYS_swapon,
            libc::SYS_swapoff,
            libc::SYS_reboot,
            libc::SYS_sethostname,
            libc::SYS_setdomainname,
            libc::SYS_unshare,
            libc::SYS_setns,
            libc::SYS_open_by_handle_at,
            libc::SYS_name_to_handle_at,
            libc::SYS_userfaultfd,
            libc::SYS_io_uring_setup,
            libc::SYS_io_uring_enter,
            libc::SYS_io_uring_register,
            libc::SYS_acct,
            libc::SYS_quotactl,
            libc::SYS_syslog,
            libc::SYS_vhangup,
            libc::SYS_fanotify_init,
            libc::SYS_lookup_dcookie,
        ]
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        &[]
    }
}

const SECCOMP_RET_ALLOW: u32 = 0x7fff_0000;
const SECCOMP_RET_ERRNO: u32 = 0x0005_0000;
const SECCOMP_RET_KILL_PROCESS: u32 = 0x8000_0000;
const AUDIT_ARCH_X86_64: u32 = 0xC000_003E;
const EPERM: u32 = 1;

// Definições BPF clássico (linux/filter.h).
const BPF_LD: u16 = 0x00;
const BPF_W: u16 = 0x00;
const BPF_ABS: u16 = 0x20;
const BPF_JMP: u16 = 0x05;
const BPF_JEQ: u16 = 0x10;
const BPF_K: u16 = 0x00;
const BPF_RET: u16 = 0x06;

#[repr(C)]
#[derive(Clone, Copy)]
struct SockFilter {
    code: u16,
    jt: u8,
    jf: u8,
    k: u32,
}

#[repr(C)]
struct SockFprog {
    len: u16,
    filter: *const SockFilter,
}

fn install_seccomp() -> io::Result<()> {
    let mut filter: Vec<SockFilter> = Vec::new();
    let ins = |code, jt, jf, k| SockFilter { code, jt, jf, k };
    // Converte sock_filter para struct esperada pelo kernel (o kernel valida
    // o tamanho? sock_fprog.len é u16).
    // arch != x86_64 => kill
    filter.push(ins(BPF_LD | BPF_W | BPF_ABS, 0, 0, 4));
    filter.push(ins(BPF_JMP | BPF_JEQ | BPF_K, 1, 0, AUDIT_ARCH_X86_64));
    filter.push(ins(BPF_RET | BPF_K, 0, 0, SECCOMP_RET_KILL_PROCESS));
    // nr = seccomp_data.nr
    filter.push(ins(BPF_LD | BPF_W | BPF_ABS, 0, 0, 0));
    for &nr in denied_syscalls() {
        let nr = nr as u32;
        // se igual: cai no RET ERRNO; se diferente: pula 1.
        filter.push(ins(BPF_JMP | BPF_JEQ | BPF_K, 0, 1, nr));
        filter.push(ins(BPF_RET | BPF_K, 0, 0, SECCOMP_RET_ERRNO | EPERM));
    }
    filter.push(ins(BPF_RET | BPF_K, 0, 0, SECCOMP_RET_ALLOW));

    let prog = SockFprog {
        len: filter.len() as u16,
        filter: filter.as_ptr(),
    };
    let rc = unsafe {
        libc::prctl(
            libc::PR_SET_SECCOMP,
            libc::SECCOMP_MODE_FILTER as libc::c_ulong,
            &prog as *const SockFprog as libc::c_ulong,
            0,
            0,
        )
    };
    if rc != 0 {
        return Err(last_errno());
    }
    Ok(())
}

fn write_file(path: &str, data: &str) -> io::Result<()> {
    let fs = std::fs::OpenOptions::new()
        .write(true)
        .open(path)
        .map_err(|e| io::Error::new(e.kind(), format!("{path}: {e}")))?;
    use std::io::Write;
    let mut fs = fs;
    fs.write_all(data.as_bytes())
        .map_err(|e| io::Error::new(e.kind(), format!("{path}: {e}")))
}

/// Aplica o sandbox no processo atual. **Só pode ser chamado no filho de um
/// zygote single-threaded, antes de qualquer thread ser criada.**
pub fn apply_sandbox() -> io::Result<()> {
    // 1. Sem ganho de privilégio.
    let rc = unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) };
    if rc != 0 {
        return Err(last_errno());
    }
    // 2. Namespaces: usuário + rede + IPC + UTS. Falha = aborta, nunca
    //    executa conteúdo sem sandbox.
    let uid = unsafe { libc::getuid() };
    let gid = unsafe { libc::getgid() };
    let rc = unsafe {
        libc::unshare(libc::CLONE_NEWUSER | libc::CLONE_NEWNET | libc::CLONE_NEWIPC | libc::CLONE_NEWUTS)
    };
    if rc != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("unshare(user+net+ipc+uts): {}", last_errno()),
        ));
    }
    write_file("/proc/self/setgroups", "deny")?;
    write_file("/proc/self/uid_map", &format!("0 {uid} 1\n"))?;
    write_file("/proc/self/gid_map", &format!("0 {gid} 1\n"))?;
    let rc = unsafe { libc::setresgid(0, 0, 0) };
    if rc != 0 {
        return Err(last_errno());
    }
    let rc = unsafe { libc::setresuid(0, 0, 0) };
    if rc != 0 {
        return Err(last_errno());
    }
    // 3. Seccomp por último: qualquer syscall necessária à preparação já foi
    //    feita; nenhum caminho de volta para desmontar o sandbox.
    install_seccomp()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn denied_list_contains_critical_syscalls() {
        let list = denied_syscalls();
        assert!(list.contains(&libc::SYS_mount));
        assert!(list.contains(&libc::SYS_ptrace));
        assert!(list.contains(&libc::SYS_bpf));
        assert!(list.contains(&libc::SYS_unshare));
    }
}
