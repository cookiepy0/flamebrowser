//! Cache HTTP em disco: um arquivo por (site do topo, URL), sem índice em RAM.

use super::header;
use crate::atom::Fx;
use std::hash::Hasher;
use std::io::Write;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

const CAP: u64 = 96 << 20;

pub struct Entry {
    pub status: u16,
    pub time: u64,
    pub heads: Vec<(String, String)>,
    pub body: Vec<u8>,
}
pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}
/// Data HTTP/cookie: `Wdy, DD Mon YYYY HH:MM:SS GMT` e variantes.
pub fn date(s: &str) -> Option<u64> {
    let (mut d, mut m, mut y, mut t) = (None, None, None, None);
    for p in s.split([' ', ',', '-']).filter(|p| !p.is_empty()) {
        if p.contains(':') {
            let v: Vec<u64> = p.split(':').filter_map(|x| x.parse().ok()).collect();
            if v.len() >= 2 {
                t = Some(v[0] * 3600 + v[1] * 60 + v.get(2).unwrap_or(&0));
            }
        } else if let Ok(n) = p.parse::<i64>() {
            if d.is_none() && p.len() <= 2 {
                d = Some(n)
            } else if y.is_none() {
                y = Some(if n < 70 { n + 2000 } else if n < 100 { n + 1900 } else { n })
            }
        } else if m.is_none() && p.len() >= 3 && p.is_char_boundary(3) {
            m = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"]
                .iter()
                .position(|x| p[..3].eq_ignore_ascii_case(x))
                .map(|x| x as i64 + 1);
        }
    }
    let (d, m, y) = (d?, m?, y?);
    // Dias desde a época (algoritmo civil de Hinnant).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let days = era * 146097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719468;
    u64::try_from(days * 86400).ok().map(|v| v + t.unwrap_or(0))
}
fn cc(h: &[(String, String)], k: &str) -> Option<String> {
    header(h, "cache-control")?.split(',').find_map(|p| {
        let (a, b) = p.split_once('=').unwrap_or((p, ""));
        a.trim().eq_ignore_ascii_case(k).then(|| b.trim().trim_matches('"').to_string())
    })
}
pub fn storable(h: &[(String, String)]) -> bool {
    cc(h, "no-store").is_none()
        && header(h, "vary").is_none_or(|v| !v.contains('*') && !v.to_ascii_lowercase().contains("cookie"))
        && (cc(h, "max-age").is_some() || header(h, "expires").is_some() || header(h, "etag").is_some() || header(h, "last-modified").is_some())
}
impl Entry {
    pub fn fresh(&self) -> bool {
        let h = &self.heads;
        if cc(h, "no-cache").is_some() {
            return false;
        }
        let life = match cc(h, "max-age").and_then(|v| v.parse::<u64>().ok()) {
            Some(v) => v,
            None => {
                let base = header(h, "date").and_then(date).unwrap_or(self.time);
                match header(h, "expires").and_then(date) {
                    Some(e) => e.saturating_sub(base),
                    // Heurística: 10% da idade do recurso.
                    None => header(h, "last-modified").and_then(date).map_or(0, |m| (base.saturating_sub(m) / 10).min(86400)),
                }
            }
        };
        let age = header(h, "age").and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
        now().saturating_sub(self.time) + age < life
    }
}
pub struct Cache {
    dir: Option<PathBuf>,
    writes: u32,
}
impl Cache {
    pub fn open(dir: Option<PathBuf>) -> Cache {
        if let Some(d) = &dir {
            let _ = std::fs::create_dir_all(d);
        }
        let c = Cache { dir, writes: 0 };
        c.trim();
        c
    }
    fn file(&self, u: &str, site: &str) -> Option<PathBuf> {
        let mut h = Fx::default();
        h.write(site.as_bytes());
        h.write_u8(0);
        h.write(u.as_bytes());
        let a = h.finish();
        h.write_u8(1);
        Some(self.dir.as_ref()?.join(format!("{a:016x}{:08x}", h.finish() as u32)))
    }
    pub fn get(&self, u: &str, site: &str) -> Option<Entry> {
        let b = std::fs::read(self.file(u, site)?).ok()?;
        let mut r = crate::ipc::R(&b);
        if r.str()? != u {
            return None;
        }
        let status = r.u32()? as u16;
        let time = (r.u32()? as u64) << 32 | r.u32()? as u64;
        let n = r.u32()?;
        let mut heads = vec![];
        for _ in 0..n {
            heads.push((r.str()?, r.str()?));
        }
        let body = r.bytes()?.to_vec();
        Some(Entry { status, time, heads, body })
    }
    pub fn put(&mut self, u: &str, site: &str, e: &Entry) {
        let Some(p) = self.file(u, site) else { return };
        let mut w = crate::ipc::W::default().str(u).u32(e.status as u32).u32((e.time >> 32) as u32).u32(e.time as u32);
        let keep: Vec<_> = e.heads.iter().filter(|h| h.0 != "set-cookie").collect();
        w = w.u32(keep.len() as u32);
        for (k, v) in keep {
            w = w.str(k).str(v);
        }
        let w = w.bytes(&e.body);
        // Escreve ao lado e renomeia: leituras nunca veem arquivo parcial.
        let t = p.with_extension("tmp");
        let ok = std::fs::File::create(&t).and_then(|mut f| f.write_all(&w.0)).is_ok();
        if !ok || std::fs::rename(&t, &p).is_err() {
            let _ = std::fs::remove_file(&t);
        }
        self.writes += 1;
        if self.writes % 200 == 0 {
            self.trim();
        }
    }
    fn trim(&self) {
        let Some(d) = &self.dir else { return };
        let Ok(rd) = std::fs::read_dir(d) else { return };
        let mut l: Vec<(SystemTime, u64, PathBuf)> = rd
            .flatten()
            .filter_map(|e| {
                let m = e.metadata().ok()?;
                Some((m.modified().ok()?, m.len(), e.path()))
            })
            .collect();
        let mut t: u64 = l.iter().map(|x| x.1).sum();
        if t <= CAP {
            return;
        }
        l.sort();
        for (_, n, p) in l {
            if t <= CAP * 3 / 4 {
                break;
            }
            let _ = std::fs::remove_file(p);
            t -= n;
        }
    }
}
