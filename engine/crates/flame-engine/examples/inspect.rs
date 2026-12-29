use flame_engine::dom::NodeData;
use flame_engine::{collect_stylesheets_for, compute_styles, html::parse_html};

fn main() {
    let path = std::env::args().nth(1).expect("html path");
    let classes: Vec<String> = std::env::args().skip(2).collect();
    let src = std::fs::read_to_string(&path).unwrap();
    let base = std::path::Path::new(&path).parent();
    let doc = parse_html(&src);
    let sheet = collect_stylesheets_for(&doc, base, 1024, 728);
    let styles = compute_styles(&doc, &sheet);
    println!("nodes={} rules={}", doc.len(), sheet.rules.len());
    for id in doc.preorder() {
        let Some(el_class) = doc.attr(id, "class") else { continue };
        if !classes.is_empty() && !classes.iter().any(|c| el_class.split_whitespace().any(|x| x == c)) {
            continue;
        }
        let s = &styles[id as usize];
        let tag = doc.tag_name(id).unwrap_or("#");
        let txt = match &doc.node(id).data {
            NodeData::Text(t) => t.trim().chars().take(30).collect::<String>(),
            _ => String::new(),
        };
        println!(
            "<{} .{}> d={:?} pos={:?} w={:?} h={:?} m=({:?},{:?},{:?},{:?}) p=({},{},{},{}) bg={:?} bgi={:?} b={:?}/{:?}/{:?} br={:?} fs={} fw={} ff={:?} lh={:?} fd={:?} ai={:?} jc={:?} gap={}/{} op={} vis={:?} z={:?} tr=({:?},{:?},{},{},{}) txt={:?}",
            tag, el_class, s.display, s.position, s.width, s.height,
            s.margin_top, s.margin_right, s.margin_bottom, s.margin_left,
            s.padding_top, s.padding_right, s.padding_bottom, s.padding_left,
            s.background, s.background_image,
            s.border_top, s.border_bottom, s.border_left, s.border_radius,
            s.font_size, s.font_weight, s.font_family, s.line_height,
            s.flex_direction, s.align_items, s.justify_content, s.row_gap, s.column_gap,
            s.opacity, s.visibility, s.z_index,
            s.transform_tx, s.transform_ty, s.transform_scale_x, s.transform_scale_y, s.transform_rotate,
            txt
        );
    }
}
