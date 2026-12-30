//! Processo de conteúdo: um documento, um processo. O laço dorme em `poll`
//! até haver entrada, rede, temporizador ou quadro devido.

use crate::font::Fonts;
use crate::ipc::{Conn, R};
use crate::page::{Page, Phase, View};
use crate::url::Url;
use std::time::{Duration, Instant};

/// Parâmetros da linha de comando do modo sem interface.
pub struct Shot {
    pub url: String,
    pub out: String,
    pub w: u32,
    pub h: u32,
    pub scale: f32,
    pub scroll: f32,
    pub wait: u64,
    pub full: bool,
    pub dark: bool,
    pub js: bool,
    pub eval: Vec<String>,
}

/// Entrega o que chegou da rede.
pub fn drain_net(p: &mut Page) {
    while let Some((k, b)) = p.net.next() {
        p.on_net(k, &b);
    }
    drain_late(p);
}
/// Quadros guardados enquanto um módulo carregava de forma síncrona.
pub fn drain_late(p: &mut Page) {
    while !p.inp.late.is_empty() || !p.inp.late_text.is_empty() {
        for (k, b) in std::mem::take(&mut p.inp.late) {
            p.on_net(k, &b);
        }
        for u in std::mem::take(&mut p.inp.late_text) {
            p.text_done(&u);
        }
    }
}
/// Roda até `until`, ou até a página assentar.
fn spin(p: &mut Page, until: Instant, settle: bool) {
    let mut quiet = Instant::now();
    loop {
        let now = Instant::now();
        if now >= until {
            return;
        }
        let mut next = until;
        if let Some(t) = p.frame_due() {
            if t <= now {
                let t0 = p.stats.frames;
                p.frame();
                if p.stats.frames != t0 {
                    quiet = Instant::now();
                }
                continue;
            }
            next = next.min(t);
        }
        if let Some(t) = crate::js::next_timer(p) {
            next = next.min(t);
        }
        if settle && p.phase == Phase::Complete && !p.busy() {
            if quiet.elapsed() > Duration::from_millis(600) {
                return;
            }
            next = next.min(now + Duration::from_millis(100));
        } else if settle {
            quiet = now;
        }
        let ms = next.saturating_duration_since(now).as_micros().div_ceil(1000) as i32;
        p.net.wait(ms);
        drain_net(p);
        crate::js::timers(p);
        if p.net.closed {
            return;
        }
    }
}
pub fn shot(s: Shot, net: Conn) -> i32 {
    let mut f = Fonts::new();
    f.preheat();
    let Some(u) = Url::parse(&s.url, None) else {
        eprintln!("URL inválida");
        return 2;
    };
    let v = View { w: s.w as f32 / s.scale, h: s.h as f32 / s.scale, scale: s.scale, dark: s.dark };
    let mut p = Page::new(u, String::new(), net, f, &v, s.js);
    p.navigate("GET", vec![], "", false);
    let t = Instant::now();
    spin(&mut p, t + Duration::from_millis(s.wait), true);
    let load = t.elapsed();
    for e in &s.eval {
        println!("{}", crate::js::eval(&mut p, e));
        spin(&mut p, Instant::now() + Duration::from_millis(1500), true);
    }
    p.layout();
    let mut h = s.h;
    if s.full {
        h = ((p.doc_size().1 * s.scale) as u32).clamp(s.h, 8000);
        p.resize_view(h as f32 / s.scale);
        spin(&mut p, Instant::now() + Duration::from_millis(3000), true);
    }
    if s.scroll != 0.0 {
        p.scroll_to(0.0, s.scroll);
        spin(&mut p, Instant::now() + Duration::from_millis(3000), true);
    }
    p.layout();
    if p.root.is_none() {
        eprintln!("sem conteúdo");
        return 1;
    }
    let px = p.snapshot(s.w, h);
    let mut b = Vec::with_capacity(px.len() * 3);
    for c in &px {
        b.extend_from_slice(&[(c >> 16) as u8, (c >> 8) as u8, *c as u8]);
    }
    if let Err(e) = image::save_buffer(&s.out, &b, s.w, h, image::ColorType::Rgb8) {
        eprintln!("{e}");
        return 1;
    }
    let st = &p.stats;
    eprintln!(
        "{} em {:?}: parse {:?} js {:?} estilo {:?} layout {:?} ({}x) lista {:?} raster {:?} ({} tiles, {} quadros); nós {}; doc {:?}; {}",
        p.url, load, st.parse, st.js, st.style, st.layout, st.layouts, st.list, st.raster, st.tiles, st.frames, p.d.nodes.len(), p.doc_size(), mem()
    );
    0
}
/// Memória privada e residente do processo, em MB.
pub fn mem() -> String {
    let s = std::fs::read_to_string("/proc/self/smaps_rollup").unwrap_or_default();
    let g = |k: &str| s.lines().filter(|l| l.starts_with(k)).filter_map(|l| l.split_whitespace().nth(1)?.parse::<f64>().ok()).sum::<f64>() / 1024.0;
    format!("privada {:.1} MB, rss {:.1} MB", g("Private_"), g("Rss:"))
}
#[allow(dead_code)]
fn _r(_: R) {}
