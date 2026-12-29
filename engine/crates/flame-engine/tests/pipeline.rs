//! Pipeline vertical S2: HTML → layout → pintura → cápsula selada →
//! apresentador validando geometria/IDs e compondo no backing store.

use flame_core::{CapsuleError, CapsuleView, LayerRegistration, Presenter, Rect};
use flame_engine::{framebuffer_to_capsules, render_html};

const PAGE: &str = "<!doctype html><html><head><style>\
    body { margin: 0; background: #ffffff; }\
    .hero { width: 300px; height: 100px; margin: 8px; background: #114488; border: 2px solid #000000; }\
    h1 { color: #dd2200; font-size: 24px; }\
    p { color: #222222; font-size: 16px; }\
    </style></head><body>\
    <div class=\"hero\"></div><h1>Flame 2G</h1><p>Teste de pipeline completo.</p>\
    </body></html>";

#[test]
fn html_reaches_presenter_through_sealed_capsule() {
    let (w, h, top) = (320, 160, 40);
    let page = render_html(PAGE, w, h);
    let caps = framebuffer_to_capsules(&page.framebuffer, 7, 1).unwrap();
    assert_eq!(caps.len(), 1, "320x160 = 5x3 tiles = 15 tiles");
    let cap = caps.into_iter().next().unwrap();
    let view = CapsuleView::open(cap.into_owned_fd()).unwrap();
    assert_eq!(view.parsed().layer_id, 7);
    assert_eq!(view.parsed().frame_seq, 1);
    assert_eq!(view.parsed().layer_w, w as u32);
    assert_eq!(view.parsed().layer_h, h as u32);

    let mut presenter = Presenter::new(
        w as u32,
        (h + top) as u32,
        Rect::new(0, top as u32, w as u32, h as u32),
        vec![LayerRegistration {
            layer_id: 7,
            origin_x: 0,
            origin_y: top as u32,
            width: w as u32,
            height: h as u32,
        }],
    )
    .unwrap();
    let stats = presenter.submit(&view).unwrap();
    assert_eq!(stats.tiles, 15);

    // Chrome (acima do content) continua intocado (0xA5).
    let backing = presenter.backing();
    let stride = w as usize * 4;
    for y in 0..top as usize {
        assert!(backing[y * stride..(y + 1) * stride]
            .iter()
            .all(|&b| b == 0xA5));
    }
    // Região de conteúdo deve ser idêntica ao framebuffer pintado.
    for y in 0..h as usize {
        let dst = (top as usize + y) * stride;
        let src = y * stride;
        assert_eq!(
            &backing[dst..dst + stride],
            &page.framebuffer.pixels[src..src + stride],
            "linha {y} diverge"
        );
    }

    // Replay da mesma seq é rejeitado.
    let page2 = render_html(PAGE, w, h);
    let cap2 = framebuffer_to_capsules(&page2.framebuffer, 7, 1)
        .unwrap()
        .into_iter()
        .next()
        .unwrap();
    let view2 = CapsuleView::open(cap2.into_owned_fd()).unwrap();
    assert!(matches!(
        presenter.submit(&view2),
        Err(CapsuleError::StaleFrame)
    ));

    // Próxima seq é aceita.
    let cap3 = framebuffer_to_capsules(&page2.framebuffer, 7, 2)
        .unwrap()
        .into_iter()
        .next()
        .unwrap();
    let view3 = CapsuleView::open(cap3.into_owned_fd()).unwrap();
    assert!(presenter.submit(&view3).is_ok());
}

#[test]
fn large_viewport_is_chunked_into_batches_with_increasing_seq() {
    // 1024x1024 = 16x16 = 256 tiles > 240 por cápsula → 2 lotes.
    let page = render_html(
        "<body style='margin:0;background:#123456'><div style='height:1024px'></div></body>",
        1024,
        1024,
    );
    let caps = framebuffer_to_capsules(&page.framebuffer, 3, 10).unwrap();
    assert_eq!(caps.len(), 2);
    assert_eq!(
        caps[0].byte_len(),
        64 + 240 * 16 + 240 * flame_core::TILE_BYTES
    );
    let mut presenter = Presenter::new(
        1024,
        1024,
        Rect::new(0, 0, 1024, 1024),
        vec![LayerRegistration {
            layer_id: 3,
            origin_x: 0,
            origin_y: 0,
            width: 1024,
            height: 1024,
        }],
    )
    .unwrap();
    // Lotes devem ser submetidos em ordem de seq crescente.
    let mut views = Vec::new();
    for cap in caps {
        views.push((cap.as_raw_fd(), cap.byte_len()));
        let view = CapsuleView::open(cap.into_owned_fd()).unwrap();
        assert!(presenter.submit(&view).is_ok());
    }
    assert_eq!(views.len(), 2);
    // Todos os pixels do framebuffer foram cobertos pelos dois lotes.
    assert_eq!(presenter.backing(), &page.framebuffer.pixels[..]);
}

#[test]
fn presenter_rejects_layer_outside_trusted_content_rect() {
    let reg = LayerRegistration {
        layer_id: 1,
        origin_x: 0,
        origin_y: 0,
        width: 64,
        height: 64,
    };
    // A geometria vem do controlador; qualquer layer fora do content rect
    // falha na criação e nunca toca no backing store.
    let res = Presenter::new(100, 100, Rect::new(0, 40, 100, 60), vec![reg]);
    assert!(matches!(res, Err(CapsuleError::DestinationOutOfBounds)));
}
