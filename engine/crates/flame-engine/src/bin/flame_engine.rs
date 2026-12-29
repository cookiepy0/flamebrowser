//! CLI mínimo do Flame Engine: HTML -> PPM e/ou cápsulas seladas.
//!
//! Uso:
//!   flame-engine --html pagina.html --width 1024 --height 728 --out page.ppm
//!   flame-engine --html pagina.html --width 1024 --height 728 --capsules 7,1
//!
//! `--capsules LAYER,SEQ` constrói as cápsulas seladas (tiles 64×64) e
//! imprime a contagem/tamanho; é a prova de que a saída de pixels passa pelo
//! protocolo de composição sem cópia sem selo.

use std::io::Read;
use std::time::Instant;

fn usage() -> ! {
    eprintln!(
        "uso: flame-engine --html ARQUIVO|- [--width N] [--height N] [--out page.ppm] [--capsules LAYER,SEQ]"
    );
    std::process::exit(2);
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut html_path: Option<String> = None;
    let mut width: i32 = 1024;
    let mut height: i32 = 728;
    let mut out_path: Option<String> = None;
    let mut capsules_arg: Option<String> = None;
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--html" => {
                i += 1;
                html_path = args.get(i).cloned();
            }
            "--width" => {
                i += 1;
                width = args.get(i).and_then(|v| v.parse().ok()).unwrap_or_else(|| usage());
            }
            "--height" => {
                i += 1;
                height = args.get(i).and_then(|v| v.parse().ok()).unwrap_or_else(|| usage());
            }
            "--out" => {
                i += 1;
                out_path = args.get(i).cloned();
            }
            "--capsules" => {
                i += 1;
                capsules_arg = args.get(i).cloned();
            }
            "-h" | "--help" => usage(),
            other => {
                eprintln!("argumento desconhecido: {other}");
                usage();
            }
        }
        i += 1;
    }
    let Some(html_path) = html_path else { usage() };
    if width <= 0 || height <= 0 || width > 16384 || height > 16384 {
        eprintln!("dimensões inválidas: {width}x{height}");
        std::process::exit(2);
    }
    let html = if html_path == "-" {
        let mut s = String::new();
        if let Err(e) = std::io::stdin().read_to_string(&mut s) {
            eprintln!("erro lendo stdin: {e}");
            std::process::exit(1);
        }
        s
    } else {
        match std::fs::read_to_string(&html_path) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("erro lendo {html_path}: {e}");
                std::process::exit(1);
            }
        }
    };
    let t0 = Instant::now();
    let base_dir = if html_path == "-" {
        None
    } else {
        std::path::Path::new(&html_path)
            .parent()
            .map(|p| p.to_path_buf())
    };
    let page = flame_engine::render_html_with_base(&html, width, height, base_dir.as_deref());
    let parse_paint_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let boxes = flame_engine::count_boxes(&page.root);
    println!(
        "pagina: {}x{} | nos={} | caixas={} | pintura={:.2} ms | titulo={:?}",
        width,
        height,
        page.doc.len(),
        boxes,
        parse_paint_ms,
        page.doc.title.as_deref().unwrap_or("")
    );
    if let Some(out) = out_path {
        let ppm = page.framebuffer.to_ppm();
        if let Err(e) = std::fs::write(&out, &ppm) {
            eprintln!("erro escrevendo {out}: {e}");
            std::process::exit(1);
        }
        println!("ppm: {out} ({} bytes)", ppm.len());
    }
    if let Some(spec) = capsules_arg {
        let Some((layer_s, seq_s)) = spec.split_once(',') else {
            eprintln!("--capsules espera LAYER,SEQ");
            std::process::exit(2);
        };
        let layer_id: u32 = layer_s.parse().unwrap_or_else(|_| usage());
        let seq: u64 = seq_s.parse().unwrap_or_else(|_| usage());
        match flame_engine::framebuffer_to_capsules(&page.framebuffer, layer_id, seq) {
            Ok(caps) => {
                let bytes: usize = caps.iter().map(|c| c.byte_len()).sum();
                println!(
                    "capsulas: {} lote(s), {} bytes selados, layer={} seq_inicial={}",
                    caps.len(),
                    bytes,
                    layer_id,
                    seq
                );
            }
            Err(e) => {
                eprintln!("erro montando cápsula: {e}");
                std::process::exit(1);
            }
        }
    }
}
