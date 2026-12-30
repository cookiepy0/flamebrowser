//! Testes do núcleo do flame-engine sem depender da internet.

use flame_engine::atom;
use flame_engine::content;
use flame_engine::css::{color, select, sheet::Block, value};
use flame_engine::dom::Document;
use flame_engine::font::Fonts;
use flame_engine::html::parse_document;
use flame_engine::ipc::{self, Conn, W};
use flame_engine::net;
use flame_engine::page::{Page, View};
use flame_engine::url::Url;
use flame_core::capsule::CapsuleView;

const CSS: &str = "body { margin: 0; background: #102030 } \
    .box { width: 80px; height: 50px; margin: 20px 0 0 30px; background: #ff0000 }";

const PAGE: &str = "<!doctype html><html><head><title>Teste</title>\
    <style>html, body { margin: 0; padding: 0 }\
    body { background: #102030 }\
    .flex { display: flex; width: 160px; height: 60px }\
    .flex > div { flex: 1; height: 60px }\
    .a { background: #ff0000 } .b { background: #00ff00 }\
    .grid { display: grid; grid-template-columns: 1fr 1fr; width: 160px; height: 40px }\
    .grid > div { background: #0000ff }\
    </style></head><body>\
    <div class=\"flex\"><div class=\"a\"></div><div class=\"b\"></div></div>\
    <div class=\"grid\"><div></div><div></div></div>\
    </body></html>";

fn feed_page(html: &str, w: f32, h: f32) -> Box<Page> {
    let (a, b) = ipc::pair().unwrap();
    let url = Url::parse("https://example.test/", None).unwrap();
    let mut p = Page::new(
        url,
        String::new(),
        Conn::new(a),
        Fonts::new(),
        &View { w, h, scale: 1.0, dark: false },
        false,
    );
    p.navigate("GET", vec![], "", false);
    let payload = |w: W| w.0[5..].to_vec();
    let head = payload(
        W::new(0)
            .u32(1)
            .u32(200)
            .str("https://example.test/")
            .u8(0)
            .u32(1)
            .str("content-type")
            .str("text/html"),
    );
    p.on_net(net::HEAD, &head);
    let data = payload(W::new(0).u32(1).bytes(html.as_bytes()));
    p.on_net(net::DATA, &data);
    let end = payload(W::new(0).u32(1).u8(1).str(""));
    p.on_net(net::END, &end);
    unsafe { libc::close(b) };
    p
}

#[test]
fn url_parses_and_resolves_common_forms() {
    let u = Url::parse("https://Example.COM:443/a/../b?x=1#frag", None).unwrap();
    assert_eq!(u.scheme, "https");
    assert_eq!(u.host, "example.com");
    assert_eq!(u.port, None);
    assert_eq!(u.path, "/b");
    assert_eq!(u.query.as_deref(), Some("x=1"));
    assert_eq!(u.frag.as_deref(), Some("frag"));
    assert_eq!(u.to_string(), "https://example.com/b?x=1#frag");

    let rel = Url::parse("../img/logo.png?v=2", Some(&u)).unwrap();
    assert_eq!(rel.to_string(), "https://example.com/img/logo.png?v=2");

    let data = Url::parse("data:text/plain;base64,SGk=", None).unwrap();
    assert!(data.opaque);
    assert_eq!(data.scheme, "data");
    assert_eq!(data.path, "text/plain;base64,SGk=");

    let file = Url::parse("file:///tmp/a%20b/index.html", None).unwrap();
    assert_eq!(file.to_string(), "file:///tmp/a%20b/index.html");
    assert_eq!(String::from_utf8(flame_engine::url::percent_decode(&file.path)).unwrap(), "/tmp/a b/index.html");

    assert!(Url::parse("http://", None).is_none());
}

#[test]
fn html_parser_builds_dom_with_entities_and_raw_text() {
    let d: Document = parse_document(
        "<!doctype html><html><head><title>A &amp; B</title>\
         <style>.x { color: red }</style></head>\
         <body><div id=\"main\" class=\"x y\" data-v=\"1\">Olá &lt;mundo&gt;</div>\
         <script>if (a < b) { x = '</div>'; }</script></body></html>",
    );
    assert!(!d.quirks);
    let body = d.body();
    assert_ne!(body, 0);
    let div = d.by_id(flame_engine::atom::Atom::new("main"));
    assert_ne!(div, 0);
    assert!(d.is(div, atom::DIV));
    assert_eq!(d.attr(div, atom::CLASS), Some("x y"));
    assert_eq!(d.attr(div, flame_engine::atom::Atom::new("data-v")), Some("1"));
    assert_eq!(d.text_content(div), "Olá <mundo>");

    let title = d.child_named(d.child_named(d.doc_el(), atom::HEAD), atom::TITLE);
    assert_eq!(d.text_content(title), "A & B");
    let style = d.child_named(d.child_named(d.doc_el(), atom::HEAD), atom::STYLE);
    assert!(d.text_content(style).contains("color: red"));
    let script = d.child_named(body, atom::SCRIPT);
    assert!(d.text_content(script).contains("x = '</div>'"));
}

#[test]
fn css_values_colors_and_selectors_parse() {
    let b = Block::parse("color: #ff0000; margin: 4px 8px !important; /* ignorado */");
    assert_eq!(b.decls.len(), 2);
    assert_eq!(b.val(&b.decls[0]), "#ff0000");
    assert!(!b.decls[0].imp);
    assert_eq!(b.val(&b.decls[1]), "4px 8px");
    assert!(b.decls[1].imp);
    assert!(b.css_text().contains("margin: 4px 8px !important;"));

    let c = color::parse("#336699", color::Rgba::BLACK, false).unwrap();
    assert_eq!((c.r, c.g, c.b, c.a), (0x33, 0x66, 0x99, 255));
    let c = color::parse("rgba(255, 0, 0, 0.5)", color::Rgba::BLACK, false).unwrap();
    assert_eq!((c.r, c.g, c.b), (255, 0, 0));
    assert!((c.a as i32 - 128).abs() <= 1);
    assert_eq!(color::parse("#12", color::Rgba::BLACK, false), None);

    let units = value::Units { em: 16.0, rem: 16.0, vw: 10.0, vh: 10.0, lh: 20.0, cqw: 10.0, cqh: 10.0 };
    assert_eq!(value::length("12px", &units).unwrap().resolve(0.0), 12.0);
    assert_eq!(value::length("50%", &units).unwrap().resolve(200.0), 100.0);
    assert_eq!(value::split("a, func(b, c), d", b',').len(), 3);

    let sels = select::parse_list("#main > .x[data-v=\"1\"], div p").unwrap();
    assert_eq!(sels.len(), 2);
}

#[test]
fn page_styles_lays_out_and_paints_offline() {
    let mut p = feed_page(PAGE, 200.0, 100.0);
    p.layout();
    let px = p.snapshot(200, 100);
    // flex ocupa x=0..160, y=0..60: duas colunas de 80px
    assert_eq!(px[30 * 200 + 40], 0xffff0000);
    assert_eq!(px[30 * 200 + 120], 0xff00ff00);
    // fundo do body visível à direita
    assert_eq!(px[30 * 200 + 180], 0xff102030);
    // grid ocupa x=0..160, y=60..100: duas células azuis
    assert_eq!(px[80 * 200 + 40], 0xff0000ff);
    assert_eq!(px[80 * 200 + 120], 0xff0000ff);
    assert_eq!(px[80 * 200 + 180], 0xff102030);
}

#[test]
fn frame_batches_get_increasing_sequence_numbers() {
    let html = "<!doctype html><html><head><style>html,body { margin:0; padding:0 }\
        body { background: #123456 } div { width: 1024px; height: 1024px }</style></head>\
        <body><div></div></body></html>";
    let mut p = feed_page(html, 1024.0, 1024.0);
    let caps = p.frame();
    assert!(caps.len() >= 2, "esperava mais de um lote de cápsulas, veio {}", caps.len());
    let mut seqs = vec![];
    for cap in caps {
        let view = CapsuleView::open(cap.into_owned_fd()).unwrap();
        seqs.push(view.parsed().frame_seq);
        assert_eq!(view.parsed().layer_id, 1);
    }
    assert_eq!(seqs, (1..=seqs.len() as u64).collect::<Vec<_>>());
}

#[test]
fn cli_shot_renders_file_url_to_png() {
    let dir = std::env::temp_dir().join(format!("flame-engine-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let html_path = dir.join("page.html");
    let png_path = dir.join("out.png");
    let page = format!(
        "<!doctype html><html><head><style>{CSS}</style></head>\
         <body><div class=\"box\"></div></body></html>"
    );
    std::fs::write(&html_path, page).unwrap();
    let status = std::process::Command::new(env!("CARGO_BIN_EXE_flame-engine"))
        .arg("--shot")
        .arg(format!("file://{}", html_path.display()))
        .arg(&png_path)
        .args(["--size", "200x100", "--no-block", "--no-js", "--wait", "1000"])
        .output()
        .unwrap();
    assert!(
        status.status.success(),
        "flame-engine --shot falhou: {}",
        String::from_utf8_lossy(&status.stderr)
    );
    let img = image::open(&png_path).unwrap().to_rgb8();
    assert_eq!(img.dimensions(), (200, 100));
    assert_eq!(img.get_pixel(0, 0).0, [0x10, 0x20, 0x30]);
    assert_eq!(img.get_pixel(50, 40).0, [0xff, 0x00, 0x00]);
    assert_eq!(img.get_pixel(180, 90).0, [0x10, 0x20, 0x30]);
    let _ = content::mem();
    let _ = std::fs::remove_dir_all(&dir);
}
