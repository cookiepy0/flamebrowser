//! Zygote limpo: single-thread, sem estado de site. Cada conteúdo nasce de um
//! `fork` novo (COW), é parado antes de executar qualquer código de usuário,
//! entra na subárvore cgroup da aba (se pedida) e só então recebe o sinal
//! para aplicar o sandbox e fazer `exec`.
//!
//! O processo filho não executa código Rust arbitrário entre `fork` e o
//! handshake: ele apenas lê um byte do pipe de sincronização. O zygote é
//! single-threaded por construção; nenhum lock de biblioteca fica preso.

use crate::protocol::{LaunchRequest, LaunchResponse};
use std::ffi::CString;
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;

fn cstring(s: &str) -> io::Result<CString> {
    CString::new(s).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL na string"))
}

fn validate_request(req: &LaunchRequest) -> io::Result<()> {
    if !req.exe.starts_with('/') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "executável precisa de caminho absoluto",
        ));
    }
    let meta = fs::metadata(&req.exe)?;
    if !meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "executável não é arquivo regular",
        ));
    }
    if req.args.len() > crate::protocol::MAX_ARGS {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "argv longo demais"));
    }
    if let Some(cg) = &req.cgroup {
        let p = Path::new(cg);
        if !p.is_absolute() || !cg.starts_with("/sys/fs/cgroup/") {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "cgroup inválido (precisa ser absoluto em /sys/fs/cgroup)",
            ));
        }
        if !p.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "diretório cgroup não existe",
            ));
        }
    }
    Ok(())
}

struct FdPair([libc::c_int; 2]);

impl FdPair {
    fn pipe_cloexec() -> io::Result<Self> {
        let mut fds = [-1 as libc::c_int; 2];
        let rc = unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(fds))
    }
    fn close(&mut self, idx: usize) {
        if self.0[idx] >= 0 {
            unsafe { libc::close(self.0[idx]) };
            self.0[idx] = -1;
        }
    }
}

impl Drop for FdPair {
    fn drop(&mut self) {
        self.close(0);
        self.close(1);
    }
}

fn write_all_fd(fd: libc::c_int, mut buf: &[u8]) -> io::Result<()> {
    while !buf.is_empty() {
        let n = unsafe { libc::write(fd, buf.as_ptr() as *const libc::c_void, buf.len()) };
        if n < 0 {
            let e = io::Error::last_os_error();
            if e.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(e);
        }
        buf = &buf[n as usize..];
    }
    Ok(())
}

fn spawn_child(req: &LaunchRequest) -> io::Result<LaunchResponse> {
    validate_request(req)?;

    // Prepara tudo antes do fork para que o filho só use dados prontos.
    let exe_c = cstring(&req.exe)?;
    let argv_c: Vec<CString> = if req.args.is_empty() {
        vec![cstring(&req.exe)?]
    } else {
        req.args
            .iter()
            .map(|a| cstring(a))
            .collect::<io::Result<Vec<_>>>()?
    };
    let mut argv_ptrs: Vec<*const libc::c_char> = argv_c.iter().map(|c| c.as_ptr()).collect();
    argv_ptrs.push(std::ptr::null());

    let mut sync_pipe = FdPair::pipe_cloexec()?;
    let mut err_pipe = FdPair::pipe_cloexec()?;

    let pid = unsafe { libc::fork() };
    if pid < 0 {
        return Err(io::Error::last_os_error());
    }
    if pid == 0 {
        // ---- filho ----
        // Fecha as pontas que não usa.
        sync_pipe.close(1); // write end
        err_pipe.close(0); // read end
        // Espera o controlador/zygote colocar este pid na subárvore cgroup.
        let mut b = 0u8;
        loop {
            let n = unsafe { libc::read(sync_pipe.0[0], &mut b as *mut u8 as *mut libc::c_void, 1) };
            if n < 0 && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                continue;
            }
            if n != 1 || b != b'G' {
                unsafe { libc::_exit(126) };
            }
            break;
        }
        sync_pipe.close(0);
        // Aplica sandbox; falha = nunca executa.
        if let Err(e) = crate::sandbox::apply_sandbox() {
            let code: i32 = e.raw_os_error().unwrap_or(libc::EACCES);
            let msg = b"SANDBOX\0";
            let _ = write_all_fd(err_pipe.0[1], msg);
            let _ = write_all_fd(err_pipe.0[1], &code.to_le_bytes());
            unsafe { libc::_exit(125) };
        }
        // Executa. Se voltar, reporta errno pelo pipe (CLOEXEC fecha no sucesso).
        unsafe {
            libc::execv(exe_c.as_ptr(), argv_ptrs.as_ptr());
        }
        let code = io::Error::last_os_error().raw_os_error().unwrap_or(libc::EIO);
        let _ = write_all_fd(err_pipe.0[1], b"EXEC\0\0");
        let _ = write_all_fd(err_pipe.0[1], &code.to_le_bytes());
        unsafe { libc::_exit(127) };
    }

    // ---- pai (zygote) ----
    sync_pipe.close(0); // read end pertence ao filho
    err_pipe.close(1); // write end pertence ao filho

    // O filho está bloqueado no pipe; ainda não rodou nada.
    if let Some(cg) = &req.cgroup {
        let procs = Path::new(cg).join("cgroup.procs");
        if let Err(e) = fs::write(&procs, pid.to_string()) {
            // Não deixa o filho prosseguir; avisa e coleta.
            sync_pipe.close(1); // EOF no filho
            unsafe { libc::kill(pid, libc::SIGKILL) };
            return Err(io::Error::new(
                e.kind(),
                format!("falha ao mover pid {pid} para {}: {e}", procs.display()),
            ));
        }
    }

    // Libera o filho para sandbox + exec.
    if let Err(e) = write_all_fd(sync_pipe.0[1], b"G") {
        sync_pipe.close(1);
        unsafe { libc::kill(pid, libc::SIGKILL) };
        return Err(e);
    }
    sync_pipe.close(1);

    // Lê o pipe de erro até EOF. EOF = exec teve sucesso (CLOEXEC).
    let mut report = Vec::new();
    let mut buf = [0u8; 64];
    loop {
        let n = unsafe {
            libc::read(
                err_pipe.0[0],
                buf.as_mut_ptr() as *mut libc::c_void,
                buf.len(),
            )
        };
        if n < 0 {
            let e = io::Error::last_os_error();
            if e.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            break;
        }
        if n == 0 {
            break;
        }
        report.extend_from_slice(&buf[..n as usize]);
    }
    err_pipe.close(0);

    if !report.is_empty() {
        let (kind, code) = if report.starts_with(b"SANDBOX\0") {
            ("sandbox", report.get(8..12))
        } else if report.starts_with(b"EXEC\0\0") {
            ("exec", report.get(6..10))
        } else {
            ("desconhecido", None)
        };
        let errno = code
            .map(|c| i32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .unwrap_or(libc::EIO);
        let desc = io::Error::from_raw_os_error(errno);
        return Ok(LaunchResponse {
            ok: false,
            pid: 0,
            message: format!("falha no {kind}: errno {errno} ({desc})"),
        });
    }

    Ok(LaunchResponse {
        ok: true,
        pid,
        message: "ok".into(),
    })
}

fn handle_stream(mut stream: UnixStream) {
    let req = match LaunchRequest::from_reader(&mut stream) {
        Ok(r) => r,
        Err(e) => {
            let _ = (LaunchResponse {
                ok: false,
                pid: 0,
                message: format!("requisição inválida: {e}"),
            })
            .to_writer(&mut stream);
            return;
        }
    };
    let resp = match spawn_child(&req) {
        Ok(r) => r,
        Err(e) => LaunchResponse {
            ok: false,
            pid: 0,
            message: format!("falha ao lançar: {e}"),
        },
    };
    let _ = resp.to_writer(&mut stream);
}

/// Roda o loop do zygote. Deve ser chamado por um binário single-threaded.
pub fn serve(socket_path: &Path) -> io::Result<()> {
    // SIGCHLD ignorado: filhos que saem são recolhidos automaticamente.
    unsafe {
        libc::signal(libc::SIGCHLD, libc::SIG_IGN);
    }
    if socket_path.exists() {
        // Remove socket residual (falha se for outro tipo de arquivo).
        let meta = fs::symlink_metadata(socket_path)?;
        if meta.file_type().is_socket() {
            fs::remove_file(socket_path)?;
        } else {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "caminho do socket existe e não é socket",
            ));
        }
    }
    if let Some(parent) = socket_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let listener = UnixListener::bind(socket_path)?;
    fs::set_permissions(socket_path, fs::Permissions::from_mode(0o600))?;
    eprintln!("flame-zygote pronto em {}", socket_path.display());
    for conn in listener.incoming() {
        match conn {
            Ok(stream) => handle_stream(stream),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => {
                eprintln!("flame-zygote accept: {e}");
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
    }
    Ok(())
}

/// Extrai o caminho do socket de uma linha de comando simples.
pub fn parse_socket_arg() -> io::Result<std::path::PathBuf> {
    let mut args = std::env::args_os().skip(1);
    let first = args.next().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "uso: flame-zygote <socket>")
    })?;
    if first == "--socket" {
        return args
            .next()
            .map(std::path::PathBuf::from)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "falta o caminho do socket"));
    }
    Ok(std::path::PathBuf::from(first))
}

/// Utilidade de teste/controle: verifica se o caminho do executável é
/// aceitável antes de enviar (o servidor revalida).
pub fn validate_exe_path(path: &str) -> bool {
    let p = Path::new(path);
    p.is_absolute() && fs::metadata(p).map(|m| m.is_file()).unwrap_or(false)
}

/// Caminho do cgroup em bytes (evita surpresas com nomes não UTF-8 em APIs
/// futuras de pidfd).
pub fn cgroup_bytes(path: &Path) -> Vec<u8> {
    path.as_os_str().as_bytes().to_vec()
}
