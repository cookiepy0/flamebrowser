//! FFI mínima da libcurl do sistema (TLS, HTTP/2, descompressão, cookies).
#![allow(clippy::missing_safety_doc)]
use std::ffi::{c_char, c_int, c_long, c_uint, c_void};

#[repr(C)]
pub struct WaitFd {
    pub fd: c_int,
    pub events: i16,
    pub revents: i16,
}
#[repr(C)]
pub struct Msg {
    pub msg: c_int,
    pub easy: *mut c_void,
    pub result: c_int,
}
#[repr(C)]
pub struct Slist {
    pub data: *mut c_char,
    pub next: *mut Slist,
}
#[repr(C)]
pub struct WsFrame {
    pub age: c_int,
    pub flags: c_int,
    pub offset: i64,
    pub bytesleft: i64,
    pub len: usize,
}
#[link(name = "curl")]
extern "C" {
    pub fn curl_global_init(f: c_long) -> c_int;
    pub fn curl_easy_init() -> *mut c_void;
    pub fn curl_easy_setopt(h: *mut c_void, o: c_int, ...) -> c_int;
    pub fn curl_easy_getinfo(h: *mut c_void, i: c_int, ...) -> c_int;
    pub fn curl_easy_cleanup(h: *mut c_void);
    pub fn curl_easy_reset(h: *mut c_void);
    pub fn curl_easy_pause(h: *mut c_void, m: c_int) -> c_int;
    pub fn curl_easy_strerror(c: c_int) -> *const c_char;
    pub fn curl_multi_init() -> *mut c_void;
    pub fn curl_multi_setopt(m: *mut c_void, o: c_int, ...) -> c_int;
    pub fn curl_multi_add_handle(m: *mut c_void, e: *mut c_void) -> c_int;
    pub fn curl_multi_remove_handle(m: *mut c_void, e: *mut c_void) -> c_int;
    pub fn curl_multi_perform(m: *mut c_void, r: *mut c_int) -> c_int;
    pub fn curl_multi_poll(m: *mut c_void, f: *mut WaitFd, n: c_uint, ms: c_int, num: *mut c_int) -> c_int;
    pub fn curl_multi_info_read(m: *mut c_void, left: *mut c_int) -> *mut Msg;
    pub fn curl_share_init() -> *mut c_void;
    pub fn curl_share_setopt(s: *mut c_void, o: c_int, ...) -> c_int;
    pub fn curl_slist_append(l: *mut c_void, s: *const c_char) -> *mut c_void;
    pub fn curl_slist_free_all(l: *mut c_void);
    pub fn curl_ws_send(h: *mut c_void, b: *const c_void, n: usize, sent: *mut usize, frag: i64, flags: c_uint) -> c_int;
    pub fn curl_ws_recv(h: *mut c_void, b: *mut c_void, n: usize, got: *mut usize, m: *mut *const WsFrame) -> c_int;
}
pub const URL: c_int = 10002;
pub const WRITEFUNCTION: c_int = 20011;
pub const WRITEDATA: c_int = 10001;
pub const HEADERFUNCTION: c_int = 20079;
pub const HEADERDATA: c_int = 10029;
pub const HTTPHEADER: c_int = 10023;
pub const CUSTOMREQUEST: c_int = 10036;
pub const POSTFIELDS: c_int = 10015;
pub const POSTFIELDSIZE: c_int = 30120;
pub const ACCEPT_ENCODING: c_int = 10102;
pub const USERAGENT: c_int = 10018;
pub const COOKIEFILE: c_int = 10031;
pub const COOKIEJAR: c_int = 10082;
pub const COOKIELIST: c_int = 10135;
pub const SHARE: c_int = 10100;
pub const NOSIGNAL: c_int = 99;
pub const CONNECTTIMEOUT: c_int = 78;
pub const LOW_TIME: c_int = 20;
pub const LOW_LIMIT: c_int = 19;
pub const PROTOCOLS: c_int = 10318;
pub const PIPEWAIT: c_int = 237;
pub const HTTP_VERSION: c_int = 84;
pub const NOBODY: c_int = 44;
pub const CONNECT_ONLY: c_int = 141;
pub const BUFFERSIZE: c_int = 98;
pub const INFO_COOKIELIST: c_int = 4194332;
pub const INFO_SOCKET: c_int = 5242924;
pub const MOPT_PIPELINING: c_int = 3;
pub const MOPT_MAX_HOST: c_int = 7;
pub const MOPT_MAX_TOTAL: c_int = 13;
pub const MOPT_MAXCONNECTS: c_int = 6;
pub const SHOPT_SHARE: c_int = 1;
pub const LOCK_COOKIE: c_int = 2;
pub const LOCK_SSL: c_int = 4;
pub const GLOBAL_DEFAULT: c_long = 3;
pub const WRITEFUNC_PAUSE: usize = 0x1000_0001;
