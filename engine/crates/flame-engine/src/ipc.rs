//! Quadros `[u32 tamanho][u8 tipo][carga]` sobre socketpairs Unix, com
//! passagem opcional de um descritor por quadro.

use std::collections::VecDeque;
use std::io;
use std::os::fd::RawFd;

pub const MAX_FRAME: usize = 64 << 20;

#[derive(Default)]
pub struct W(pub Vec<u8>);
impl W {
    pub fn new(kind: u8) -> W {
        W(vec![0, 0, 0, 0, kind])
    }
    pub fn u8(mut self, v: u8) -> W {
        self.0.push(v);
        self
    }
    pub fn u32(mut self, v: u32) -> W {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }
    pub fn f32(self, v: f32) -> W {
        self.u32(v.to_bits())
    }
    pub fn bytes(self, b: &[u8]) -> W {
        let mut w = self.u32(b.len() as u32);
        w.0.extend_from_slice(b);
        w
    }
    pub fn str(self, s: &str) -> W {
        self.bytes(s.as_bytes())
    }
    fn done(mut self) -> Vec<u8> {
        let n = (self.0.len() - 4) as u32;
        self.0[..4].copy_from_slice(&n.to_le_bytes());
        self.0
    }
}
pub struct R<'a>(pub &'a [u8]);
impl<'a> R<'a> {
    pub fn u8(&mut self) -> Option<u8> {
        let (a, b) = self.0.split_first()?;
        self.0 = b;
        Some(*a)
    }
    pub fn u32(&mut self) -> Option<u32> {
        if self.0.len() < 4 {
            return None;
        }
        let (a, b) = self.0.split_at(4);
        self.0 = b;
        Some(u32::from_le_bytes(a.try_into().unwrap()))
    }
    pub fn f32(&mut self) -> Option<f32> {
        self.u32().map(f32::from_bits).map(|v| if v.is_finite() { v } else { 0.0 })
    }
    pub fn bytes(&mut self) -> Option<&'a [u8]> {
        let n = self.u32()? as usize;
        if self.0.len() < n {
            return None;
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Some(a)
    }
    pub fn str(&mut self) -> Option<String> {
        self.bytes().map(|b| String::from_utf8_lossy(b).into_owned())
    }
}
pub struct Conn {
    pub fd: RawFd,
    rb: Vec<u8>,
    rp: usize,
    out: VecDeque<(Vec<u8>, Option<RawFd>)>,
    op: usize,
    pub queued: usize,
    pub closed: bool,
}
pub fn pair() -> io::Result<(RawFd, RawFd)> {
    let mut f = [0; 2];
    if unsafe { libc::socketpair(libc::AF_UNIX, libc::SOCK_STREAM | libc::SOCK_CLOEXEC, 0, f.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((f[0], f[1]))
}
impl Conn {
    pub fn new(fd: RawFd) -> Conn {
        unsafe {
            let f = libc::fcntl(fd, libc::F_GETFL);
            libc::fcntl(fd, libc::F_SETFL, f | libc::O_NONBLOCK);
        }
        Conn { fd, rb: vec![], rp: 0, out: VecDeque::new(), op: 0, queued: 0, closed: false }
    }
    pub fn send(&mut self, w: W) {
        self.send_fd(w, None)
    }
    /// Entrega o quadro (e a posse do descritor); escreve o que couber.
    pub fn send_fd(&mut self, w: W, fd: Option<RawFd>) {
        let v = w.done();
        self.queued += v.len();
        self.out.push_back((v, fd));
        self.flush();
    }
    pub fn pending(&self) -> bool {
        !self.out.is_empty()
    }
    pub fn flush(&mut self) {
        while let Some((b, fd)) = self.out.front_mut() {
            let part = &b[self.op..];
            let n = unsafe {
                let mut iov = libc::iovec { iov_base: part.as_ptr() as *mut _, iov_len: part.len() };
                let mut m: libc::msghdr = std::mem::zeroed();
                m.msg_iov = &mut iov;
                m.msg_iovlen = 1;
                let mut cb = [0u64; 4];
                if let Some(f) = fd {
                    m.msg_control = cb.as_mut_ptr() as *mut _;
                    m.msg_controllen = libc::CMSG_SPACE(4) as _;
                    let c = libc::CMSG_FIRSTHDR(&m);
                    (*c).cmsg_level = libc::SOL_SOCKET;
                    (*c).cmsg_type = libc::SCM_RIGHTS;
                    (*c).cmsg_len = libc::CMSG_LEN(4) as _;
                    *(libc::CMSG_DATA(c) as *mut i32) = *f;
                }
                libc::sendmsg(self.fd, &m, libc::MSG_NOSIGNAL)
            };
            if n < 0 {
                let e = io::Error::last_os_error();
                match e.raw_os_error() {
                    Some(libc::EAGAIN) => return,
                    Some(libc::EINTR) => continue,
                    _ => {
                        self.closed = true;
                        for (_, f) in self.out.drain(..) {
                            if let Some(f) = f {
                                unsafe { libc::close(f) };
                            }
                        }
                        self.queued = 0;
                        return;
                    }
                }
            }
            if let Some(f) = fd.take() {
                unsafe { libc::close(f) };
            }
            self.op += n as usize;
            self.queued -= n as usize;
            if self.op == b.len() {
                self.out.pop_front();
                self.op = 0;
            }
        }
    }
    /// Lê o que houver no socket. Falso quando o outro lado fechou.
    pub fn fill(&mut self) -> bool {
        if self.rp > 0 && self.rp == self.rb.len() {
            self.rb.clear();
            self.rp = 0;
            if self.rb.capacity() > 1 << 20 {
                self.rb = vec![];
            }
        } else if self.rp > 1 << 16 {
            self.rb.drain(..self.rp);
            self.rp = 0;
        }
        for _ in 0..16 {
            let n0 = self.rb.len();
            self.rb.reserve(64 << 10);
            let n = unsafe { libc::recv(self.fd, self.rb.as_mut_ptr().add(n0) as *mut _, 64 << 10, 0) };
            if n > 0 {
                unsafe { self.rb.set_len(n0 + n as usize) };
                if (n as usize) < 64 << 10 {
                    return true;
                }
                continue;
            }
            if n == 0 {
                self.closed = true;
                return false;
            }
            match io::Error::last_os_error().raw_os_error() {
                Some(libc::EAGAIN) => return true,
                Some(libc::EINTR) => continue,
                _ => {
                    self.closed = true;
                    return false;
                }
            }
        }
        true
    }
    /// Próximo quadro completo: (tipo, carga).
    pub fn next(&mut self) -> Option<(u8, Vec<u8>)> {
        let b = &self.rb[self.rp..];
        if b.len() < 4 {
            return None;
        }
        let n = u32::from_le_bytes(b[..4].try_into().unwrap()) as usize;
        if n == 0 || n > MAX_FRAME {
            self.closed = true;
            return None;
        }
        if b.len() < 4 + n {
            return None;
        }
        let r = (b[4], b[5..4 + n].to_vec());
        self.rp += 4 + n;
        Some(r)
    }
    /// Espera bloqueante por dados (chamadas síncronas do JS).
    pub fn wait(&mut self, ms: i32) -> bool {
        let ev = libc::POLLIN | if self.pending() { libc::POLLOUT } else { 0 };
        let mut p = libc::pollfd { fd: self.fd, events: ev, revents: 0 };
        let n = unsafe { libc::poll(&mut p, 1, ms) };
        if n > 0 {
            if p.revents & libc::POLLOUT != 0 {
                self.flush();
            }
            if p.revents & (libc::POLLIN | libc::POLLHUP) != 0 {
                self.fill();
            }
        }
        n > 0 && !self.closed
    }
}
impl Drop for Conn {
    fn drop(&mut self) {
        unsafe { libc::close(self.fd) };
        for (_, f) in self.out.drain(..) {
            if let Some(f) = f {
                unsafe { libc::close(f) };
            }
        }
    }
}
