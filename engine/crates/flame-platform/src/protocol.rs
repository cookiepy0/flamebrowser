//! Protocolo do zygote: requisição de lançamento e resposta.
//!
//! Frames com tamanho prefixado (u32 little-endian), limites estritos para
//! não confiar em bytes de quem chama. O socket fica no sistema de arquivos
//! com permissão 0600; mais adiante o controlador o conecta por descritor
//! herdado.

use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;

pub const MAX_STR_LEN: usize = 4096;
pub const MAX_ARGS: usize = 128;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchRequest {
    /// Executável absoluto (validado no servidor).
    pub exe: String,
    pub args: Vec<String>,
    /// Diretório cgroup (`.../tab-<id>`) para onde o filho é movido antes do
    /// exec; se `None`, o filho fica no cgroup do zygote (uso de teste).
    pub cgroup: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchResponse {
    pub ok: bool,
    /// PID do processo criado quando `ok`; 0 em falha.
    pub pid: i32,
    pub message: String,
}

fn write_u32(w: &mut impl Write, v: u32) -> io::Result<()> {
    w.write_all(&v.to_le_bytes())
}

fn read_u32(r: &mut impl Read) -> io::Result<u32> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b)?;
    Ok(u32::from_le_bytes(b))
}

fn write_str(w: &mut impl Write, s: &str) -> io::Result<()> {
    if s.len() > MAX_STR_LEN {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "string longa demais"));
    }
    write_u32(w, s.len() as u32)?;
    w.write_all(s.as_bytes())
}

fn read_str(r: &mut impl Read) -> io::Result<String> {
    let len = read_u32(r)? as usize;
    if len > MAX_STR_LEN {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "string longa demais"));
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf)?;
    String::from_utf8(buf).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "UTF-8 inválido"))
}

impl LaunchRequest {
    pub fn to_writer(&self, w: &mut impl Write) -> io::Result<()> {
        if self.args.len() > MAX_ARGS {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "argv longo demais"));
        }
        write_str(w, &self.exe)?;
        write_u32(w, self.args.len() as u32)?;
        for a in &self.args {
            write_str(w, a)?;
        }
        match &self.cgroup {
            Some(c) => {
                write_u32(w, 1)?;
                write_str(w, c)?;
            }
            None => write_u32(w, 0)?,
        }
        w.flush()
    }

    pub fn from_reader(r: &mut impl Read) -> io::Result<Self> {
        let exe = read_str(r)?;
        let argc = read_u32(r)? as usize;
        if argc > MAX_ARGS {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "argv longo demais"));
        }
        let mut args = Vec::with_capacity(argc);
        for _ in 0..argc {
            args.push(read_str(r)?);
        }
        let has_cgroup = read_u32(r)?;
        if has_cgroup > 1 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "flag inválida"));
        }
        let cgroup = if has_cgroup == 1 {
            Some(read_str(r)?)
        } else {
            None
        };
        Ok(Self { exe, args, cgroup })
    }
}

impl LaunchResponse {
    pub fn to_writer(&self, w: &mut impl Write) -> io::Result<()> {
        write_u32(w, if self.ok { 1 } else { 0 })?;
        write_u32(w, self.pid as u32)?;
        write_str(w, &self.message)?;
        w.flush()
    }

    pub fn from_reader(r: &mut impl Read) -> io::Result<Self> {
        let ok = read_u32(r)?;
        if ok > 1 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "status inválido"));
        }
        let pid = read_u32(r)? as i32;
        let message = read_str(r)?;
        Ok(Self {
            ok: ok == 1,
            pid,
            message,
        })
    }
}

/// Cliente: pede ao zygote para lançar um processo. O chamador é responsável
/// por fechar a conexão; o zygote responde só depois de o filho estar parado
/// no cgroup pedido (ou imediatamente com erro).
pub fn launch(socket_path: &std::path::Path, req: &LaunchRequest) -> io::Result<LaunchResponse> {
    let mut stream = UnixStream::connect(socket_path)?;
    req.to_writer(&mut stream)?;
    LaunchResponse::from_reader(&mut stream)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_request_and_response() {
        let req = LaunchRequest {
            exe: "/bin/true".into(),
            args: vec!["true".into()],
            cgroup: Some("/sys/fs/cgroup/x/tab-1".into()),
        };
        let mut buf = Vec::new();
        req.to_writer(&mut buf).unwrap();
        let parsed = LaunchRequest::from_reader(&mut buf.as_slice()).unwrap();
        assert_eq!(parsed, req);

        let resp = LaunchResponse {
            ok: true,
            pid: 1234,
            message: "ok".into(),
        };
        let mut buf = Vec::new();
        resp.to_writer(&mut buf).unwrap();
        let parsed = LaunchResponse::from_reader(&mut buf.as_slice()).unwrap();
        assert_eq!(parsed, resp);
    }

    #[test]
    fn rejects_oversized_string() {
        let mut buf = Vec::new();
        write_u32(&mut buf, (MAX_STR_LEN + 1) as u32).unwrap();
        assert!(LaunchRequest::from_reader(&mut buf.as_slice()).is_err());
    }
}
