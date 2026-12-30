//! Interface entre a página e o JavaScript. Ainda sem VM: as funções abaixo
//! fixam as assinaturas que `page/` usa e não executam nada.
#![allow(unused_variables)]
use crate::dom::NodeId;
use crate::ipc::R;
use crate::page::Page;
use std::rc::Rc;
pub const CHECKED: u32 = 1 << 20;
pub const VALUE: u32 = 1 << 20;
pub struct Js {}
impl Js {
    pub fn new(p: &mut Page) -> Box<Js> { Box::new(Js {}) }
    pub fn ready_state(&mut self) {}
    pub fn wants_frame(&self) -> bool { false }
}
type H = [(String, String)];
pub fn fetch_head(p: &mut Page, j: u32, st: u16, url: &str, red: bool, h: &H) {}
pub fn fetch_data(p: &mut Page, j: u32, d: &[u8]) {}
pub fn fetch_end(p: &mut Page, j: u32, e: Option<String>) {}
pub fn ws_event(p: &mut Page, k: u8, id: u32, r: &mut R) {}
pub fn fire(p: &mut Page, n: NodeId, t: &str, b: bool, c: bool) -> bool { true }
pub fn window_event(p: &mut Page, t: &str) {}
pub fn later(p: &mut Page, n: NodeId, t: &str) {}
pub fn run(p: &mut Page, n: NodeId, text: &str, url: &str, module: bool, ext: bool) {}
pub fn import_map(p: &mut Page, t: &str) {}
pub fn ordered(p: &mut Page, n: NodeId) -> bool { false }
pub fn image_ready(p: &mut Page, u: &Rc<str>) {}
pub fn resized(p: &mut Page) {}
pub fn scrolled(p: &mut Page, n: NodeId) {}
pub fn frame(p: &mut Page) {}
pub fn hover(p: &mut Page, a: NodeId, b: NodeId, x: f32, y: f32, m: u32) {}
pub fn mouse(p: &mut Page, n: NodeId, t: &str, x: f32, y: f32, b: u32, c: u32, m: u32) -> bool { true }
pub fn mouse_ex(p: &mut Page, n: NodeId, t: &str, x: f32, y: f32, b: u32, c: u32, m: u32, trusted: bool) -> bool { true }
pub fn wheel(p: &mut Page, n: NodeId, x: f32, y: f32, dx: f32, dy: f32, m: u32) -> bool { true }
pub fn key(p: &mut Page, n: NodeId, t: &str, key: &str, code: &str, m: u32, rep: bool) -> bool { true }
pub fn input(p: &mut Page, n: NodeId, t: &str, data: &str, ty: &str) -> bool { true }
pub fn paste(p: &mut Page, n: NodeId, s: &str) -> bool { true }
pub fn focus_moved(p: &mut Page, a: NodeId, b: NodeId) {}
pub fn selection(p: &mut Page) {}
pub fn hash_changed(p: &mut Page, old: &str) {}
pub fn eval_url(p: &mut Page, s: &str) {}
pub fn submit(p: &mut Page, f: NodeId, by: NodeId) -> bool { true }
pub fn popover(p: &mut Page, n: NodeId, a: &str) {}
pub fn close_dialog(p: &mut Page, n: NodeId) {}
pub fn next_timer(p: &mut Page) -> Option<std::time::Instant> { None }
pub fn timers(p: &mut Page) {}
pub fn eval(p: &mut Page, s: &str) -> String { String::new() }
