use flame_engine::{content, ipc, net};
use std::path::PathBuf;

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let val = |k: &str| a.iter().position(|x| x == k).and_then(|i| a.get(i + 1)).cloned();
    let has = |k: &str| a.iter().any(|x| x == k);
    let opts = net::Opts {
        profile: val("--profile").map(PathBuf::from),
        ua: std::env::var("FLAME_UA").unwrap_or_else(|_| flame_engine::UA.into()),
        lang: val("--lang").unwrap_or_else(|| "pt-BR,pt;q=0.9,en;q=0.8".into()),
        block: !has("--no-block"),
    };
    if let Some(i) = a.iter().position(|x| x == "--shot") {
        let (Some(url), Some(out)) = (a.get(i + 1), a.get(i + 2)) else {
            eprintln!("uso: flame-engine --shot URL saida.png [--size LxA] [--scale N] [--scroll Y] [--full] [--wait ms] [--no-js] [--dark] [--eval JS]");
            std::process::exit(2);
        };
        let (w, h) = val("--size").and_then(|s| s.split_once('x').and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)))).unwrap_or((1280, 800));
        let s = content::Shot {
            url: url.clone(),
            out: out.clone(),
            w,
            h,
            scale: val("--scale").and_then(|v| v.parse().ok()).unwrap_or(1.0),
            scroll: val("--scroll").and_then(|v| v.parse().ok()).unwrap_or(0.0),
            wait: val("--wait").and_then(|v| v.parse().ok()).unwrap_or(15000),
            full: has("--full"),
            dark: has("--dark"),
            js: !has("--no-js"),
            eval: a.iter().enumerate().filter(|x| x.1 == "--eval").filter_map(|x| a.get(x.0 + 1).cloned()).collect(),
        };
        let (x, y) = ipc::pair().expect("socketpair");
        match unsafe { libc::fork() } {
            0 => {
                unsafe { libc::close(x) };
                net::run(opts, None, vec![y])
            }
            _ => {
                unsafe { libc::close(y) };
                std::process::exit(content::shot(s, ipc::Conn::new(x)))
            }
        }
    }
    eprintln!("flame-engine: use --shot ou --zygote");
    std::process::exit(2);
}
