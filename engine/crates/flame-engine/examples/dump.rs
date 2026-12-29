use flame_engine::dom::NodeData;
use flame_engine::{collect_stylesheets, compute_styles, html::parse_html, layout::layout_document};

fn main() {
    let path = std::env::args().nth(1).expect("html path");
    let src = std::fs::read_to_string(&path).unwrap();
    let doc = parse_html(&src);
    let sheet = collect_stylesheets(&doc);
    let styles = compute_styles(&doc, &sheet);
    let root = layout_document(&doc, &styles, 1024, 728);
    println!(
        "nodes={} rules={} title={:?}",
        doc.len(),
        sheet.rules.len(),
        doc.title
    );
    // Body + its direct children
    let body = doc
        .preorder()
        .find(|&id| doc.tag_name(id) == Some("body"));
    if let Some(body) = body {
        let st = &styles[body as usize];
        println!(
            "BODY display={:?} color={:?} bg={:?} w={:?} h={:?}",
            st.display, st.color, st.background, st.width, st.height
        );
        for c in doc.children(body).take(30) {
            let cs = &styles[c as usize];
            let tag = doc.tag_name(c).unwrap_or("#");
            let cls = doc.attr(c, "class").unwrap_or("");
            let txt = match &doc.node(c).data {
                NodeData::Text(t) => t.trim().chars().take(25).collect::<String>(),
                _ => String::new(),
            };
            println!(
                "  child <{} class={:?}> display={:?} color={:?} bg={:?} txt={:?}",
                tag, cls, cs.display, cs.color, cs.background, txt
            );
        }
    }
    let mut lines = 0;
    root.walk(&mut |b| {
        let tag = doc.tag_name(b.node).unwrap_or("#");
        let cls = doc.attr(b.node, "class").unwrap_or("");
        if b.border_rect.w > 0 && b.border_rect.h > 0 && !b.lines.is_empty() {
            lines += b.lines.len();
            if lines <= 30 {
                println!(
                    "BOX <{} .{}> kind={:?} rect={:?} lines={}",
                    tag,
                    cls,
                    b.kind,
                    b.border_rect,
                    b.lines.len()
                );
                for l in b.lines.iter().take(2) {
                    let s: String = l
                        .fragments
                        .iter()
                        .map(|f| f.text.as_str())
                        .collect::<Vec<_>>()
                        .join(" ");
                    println!("   line rect={:?} text={:?}", l.rect, s.chars().take(60).collect::<String>());
                }
            }
        }
    });
    println!("total lines={lines}");
}
