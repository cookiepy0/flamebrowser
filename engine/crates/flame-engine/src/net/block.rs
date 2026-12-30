//! Bloqueio de anúncios na rede. Lê as mesmas listas do FlameBrowser
//! (`<perfil>/adblock/*.txt`) e guarda só hashes de host ordenados.

use super::Dest;
use crate::atom::Fx;
use crate::url::Url;
use std::hash::Hasher;
use std::path::Path;

const BUILTIN: &str = "doubleclick.net googlesyndication.com googleadservices.com google-analytics.com googletagmanager.com \
googletagservices.com adservice.google.com 2mdn.net amazon-adsystem.com adnxs.com taboola.com outbrain.com criteo.com criteo.net \
rubiconproject.com pubmatic.com openx.net casalemedia.com adsrvr.org scorecardresearch.com quantserve.com moatads.com hotjar.com \
mgid.com revcontent.com popads.net popcash.net propellerads.com adsterra.com exoclick.com smartadserver.com teads.tv navdmp.com \
tailtarget.com bat.bing.com clarity.ms mc.yandex.ru advertising.com 3lift.com sharethrough.com indexww.com bidswitch.net yieldmo.com zedo.com";

#[derive(Default)]
pub struct Lists {
    /// (hash do host, só terceiros)
    deny: Vec<(u64, bool)>,
    allow: Vec<u64>,
    sites: Vec<u64>,
}
fn h(s: &str) -> u64 {
    let mut f = Fx::default();
    f.write(s.as_bytes());
    f.finish()
}
impl Lists {
    pub fn load(profile: Option<&Path>) -> Lists {
        let mut l = Lists::default();
        for d in BUILTIN.split_ascii_whitespace() {
            l.deny.push((h(d), true));
        }
        if let Some(d) = profile.map(|p| p.join("adblock")) {
            if let Ok(r) = std::fs::read_dir(&d) {
                for e in r.flatten() {
                    let p = e.path();
                    let n = p.file_name().and_then(|n| n.to_str()).unwrap_or("").to_string();
                    if !n.ends_with(".txt") {
                        continue;
                    }
                    let Ok(t) = std::fs::read(&p) else { continue };
                    let t = String::from_utf8_lossy(&t);
                    if n == "allow.txt" {
                        l.sites.extend(t.lines().map(|x| h(x.trim())));
                    } else {
                        t.lines().for_each(|x| l.rule(x.trim()));
                    }
                }
            }
        }
        l.deny.sort_unstable();
        l.deny.dedup_by_key(|x| x.0);
        l.deny.shrink_to_fit();
        l.allow.sort_unstable();
        l.sites.sort_unstable();
        l
    }
    fn rule(&mut self, r: &str) {
        let (r, ok) = match r.strip_prefix("@@") {
            Some(r) => (r, true),
            None => (r, false),
        };
        let Some(r) = r.strip_prefix("||") else { return };
        let (host, opt) = match r.split_once('$') {
            Some((a, b)) => (a, b),
            None => (r, ""),
        };
        let Some(host) = host.strip_suffix('^') else { return };
        if host.contains(['/', '*', '^']) || !host.contains('.') {
            return;
        }
        let mut third = false;
        for o in opt.split(',').filter(|o| !o.is_empty()) {
            match o {
                "third-party" | "3p" => third = true,
                "all" | "important" => {}
                // Restrições que não sabemos avaliar: ignora a regra.
                _ if !ok => return,
                _ => return,
            }
        }
        if ok {
            self.allow.push(h(host));
        } else {
            self.deny.push((h(host), third));
        }
    }
    /// Verdadeiro se o pedido deve ser barrado.
    pub fn hit(&self, u: &Url, top: &str, _d: Dest) -> bool {
        if self.deny.is_empty() || top.is_empty() || self.sites.binary_search(&h(top)).is_ok() {
            return false;
        }
        let third = u.site() != top;
        let mut s = u.host.as_str();
        let mut hit = false;
        loop {
            let k = h(s);
            if self.allow.binary_search(&k).is_ok() {
                return false;
            }
            if let Ok(i) = self.deny.binary_search_by_key(&k, |x| x.0) {
                hit |= third || !self.deny[i].1;
            }
            match s.split_once('.') {
                Some((_, r)) if r.contains('.') => s = r,
                _ => return hit,
            }
        }
    }
}
