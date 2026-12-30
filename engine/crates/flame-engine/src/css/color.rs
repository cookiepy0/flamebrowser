//! Cores CSS → RGBA de 8 bits.
use super::value::{angle, func, num, num_pct, number, parts, split};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Default, Debug)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}
impl Rgba {
    pub const fn rgb(v: u32) -> Self {
        Self { r: (v >> 16) as u8, g: (v >> 8) as u8, b: v as u8, a: 255 }
    }
    pub const BLACK: Rgba = Rgba::rgb(0);
    pub const WHITE: Rgba = Rgba::rgb(0xffffff);
    pub const TRANSPARENT: Rgba = Rgba { r: 0, g: 0, b: 0, a: 0 };
    fn f(r: f32, g: f32, b: f32, a: f32) -> Self {
        let c = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        Self { r: c(r), g: c(g), b: c(b), a: c(a) }
    }
    pub fn css(self) -> String {
        if self.a == 255 {
            format!("rgb({}, {}, {})", self.r, self.g, self.b)
        } else {
            let a = (self.a as f32 / 255.0 * 1000.0).round() / 1000.0;
            format!("rgba({}, {}, {}, {})", self.r, self.g, self.b, a)
        }
    }
    pub fn with_alpha(self, k: f32) -> Self {
        Self { a: (self.a as f32 * k).round() as u8, ..self }
    }
}

fn hex(s: &str) -> Option<Rgba> {
    let v = u32::from_str_radix(s, 16).ok()?;
    let d = |x: u32| ((x & 15) * 17) as u8;
    Some(match s.len() {
        3 => Rgba { r: d(v >> 8), g: d(v >> 4), b: d(v), a: 255 },
        4 => Rgba { r: d(v >> 12), g: d(v >> 8), b: d(v >> 4), a: d(v) },
        6 => Rgba::rgb(v),
        8 => Rgba { r: (v >> 24) as u8, g: (v >> 16) as u8, b: (v >> 8) as u8, a: v as u8 },
        _ => return None,
    })
}

pub fn parse(s: &str, cur: Rgba, dark: bool) -> Option<Rgba> {
    let s = s.trim();
    if let Some(h) = s.strip_prefix('#') {
        return hex(h);
    }
    if let Some((n, a)) = func(s) {
        return function(&n.to_ascii_lowercase(), a, cur, dark);
    }
    if s.len() > 24 || s.is_empty() {
        return None;
    }
    let l = s.to_ascii_lowercase();
    match l.as_str() {
        "transparent" => return Some(Rgba::TRANSPARENT),
        "currentcolor" => return Some(cur),
        "canvas" | "field" | "window" => return Some(if dark { Rgba::rgb(0x1e1e1e) } else { Rgba::WHITE }),
        "canvastext" | "fieldtext" | "buttontext" | "windowtext" | "menutext" | "infotext" | "captiontext" => {
            return Some(if dark { Rgba::WHITE } else { Rgba::BLACK })
        }
        "buttonface" | "threedface" | "menu" => return Some(Rgba::rgb(0xefefef)),
        "buttonborder" | "threedshadow" => return Some(Rgba::rgb(0x767676)),
        "linktext" => return Some(Rgba::rgb(0x0000ee)),
        "visitedtext" => return Some(Rgba::rgb(0x551a8b)),
        "activetext" => return Some(Rgba::rgb(0xff0000)),
        "highlight" | "selecteditem" | "accentcolor" => return Some(Rgba::rgb(0x3584e4)),
        "highlighttext" | "selecteditemtext" | "accentcolortext" => return Some(Rgba::WHITE),
        "graytext" => return Some(Rgba::rgb(0x808080)),
        "mark" => return Some(Rgba::rgb(0xffff00)),
        "marktext" => return Some(Rgba::BLACK),
        _ => {}
    }
    NAMED.binary_search_by(|p| p.0.cmp(l.as_str())).ok().map(|i| Rgba::rgb(NAMED[i].1))
}

fn args(a: &str) -> (Vec<&str>, Option<&str>) {
    let p: Vec<&str> = parts(a).into_iter().filter(|x| *x != ",").collect();
    match p.iter().position(|x| *x == "/") {
        Some(i) => (p[..i].to_vec(), p.get(i + 1).copied()),
        None if p.len() == 4 => (p[..3].to_vec(), Some(p[3])),
        None => (p, None),
    }
}
fn comp(s: &str, scale: f32) -> Option<f32> {
    if s.eq_ignore_ascii_case("none") {
        return Some(0.0);
    }
    match number(s) {
        Some((v, "%")) => Some(v / 100.0 * scale),
        Some((v, "")) => Some(v),
        _ => num(s),
    }
}

fn function(n: &str, a: &str, cur: Rgba, dark: bool) -> Option<Rgba> {
    if n == "light-dark" {
        let v = split(a, b',');
        return parse(v.get(dark as usize)?, cur, dark);
    }
    if n == "color-mix" {
        return mix(a, cur, dark);
    }
    let (mut p, al) = args(a);
    // Sintaxe relativa: `rgb(from cor r g b / a)`.
    if p.first().is_some_and(|x| x.eq_ignore_ascii_case("from")) {
        return relative(n, &p[1..], al, cur, dark);
    }
    let alpha = match al {
        Some(x) => {
            if x.eq_ignore_ascii_case("none") {
                0.0
            } else {
                num_pct(x)?
            }
        }
        None => 1.0,
    };
    if n == "color" {
        let sp = p.remove(0).to_ascii_lowercase();
        if p.len() < 3 {
            return None;
        }
        let v = [comp(p[0], 1.0)?, comp(p[1], 1.0)?, comp(p[2], 1.0)?];
        let c = match sp.as_str() {
            "display-p3" => {
                let l = v.map(to_lin);
                [
                    1.2249 * l[0] - 0.2247 * l[1],
                    -0.0420 * l[0] + 1.0419 * l[1],
                    -0.0197 * l[0] - 0.0786 * l[1] + 1.0979 * l[2],
                ]
                .map(to_gam)
            }
            "srgb-linear" => v.map(to_gam),
            _ => v,
        };
        return Some(Rgba::f(c[0], c[1], c[2], alpha));
    }
    if p.len() < 3 {
        return None;
    }
    let c = to_rgb(n, [p[0], p[1], p[2]])?;
    Some(Rgba::f(c[0], c[1], c[2], alpha))
}

fn hue(s: &str) -> Option<f32> {
    if s.eq_ignore_ascii_case("none") {
        return Some(0.0);
    }
    num(s).or_else(|| angle(s)).map(|h| h.rem_euclid(360.0))
}

fn to_rgb(n: &str, p: [&str; 3]) -> Option<[f32; 3]> {
    Some(match n {
        "rgb" | "rgba" => [comp(p[0], 255.0)? / 255.0, comp(p[1], 255.0)? / 255.0, comp(p[2], 255.0)? / 255.0],
        "hsl" | "hsla" => hsl(hue(p[0])?, comp(p[1], 100.0)? / 100.0, comp(p[2], 100.0)? / 100.0),
        "hwb" => {
            let (w, b) = (comp(p[1], 100.0)? / 100.0, comp(p[2], 100.0)? / 100.0);
            if w + b >= 1.0 {
                [w / (w + b); 3]
            } else {
                hsl(hue(p[0])?, 1.0, 0.5).map(|c| c * (1.0 - w - b) + w)
            }
        }
        "lab" => lab(comp(p[0], 100.0)?, comp(p[1], 125.0)?, comp(p[2], 125.0)?),
        "lch" => {
            let (l, c, h) = (comp(p[0], 100.0)?, comp(p[1], 150.0)?, hue(p[2])?.to_radians());
            lab(l, c * h.cos(), c * h.sin())
        }
        "oklab" => oklab(comp(p[0], 1.0)?, comp(p[1], 0.4)?, comp(p[2], 0.4)?),
        "oklch" => {
            let (l, c, h) = (comp(p[0], 1.0)?, comp(p[1], 0.4)?, hue(p[2])?.to_radians());
            oklab(l, c * h.cos(), c * h.sin())
        }
        _ => return None,
    })
}
fn hsl(h: f32, s: f32, l: f32) -> [f32; 3] {
    let (s, l) = (s.clamp(0.0, 1.0), l.clamp(0.0, 1.0));
    let f = |n: f32| {
        let k = (n + h / 30.0) % 12.0;
        l - s * l.min(1.0 - l) * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0)
    };
    [f(0.0), f(8.0), f(4.0)]
}
fn to_gam(v: f32) -> f32 {
    if v <= 0.0031308 {
        v * 12.92
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    }
}
fn to_lin(v: f32) -> f32 {
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}
fn lab(l: f32, a: f32, b: f32) -> [f32; 3] {
    let fy = (l + 16.0) / 116.0;
    let g = |t: f32| if t > 6.0 / 29.0 { t * t * t } else { 3.0 * (6.0f32 / 29.0).powi(2) * (t - 4.0 / 29.0) };
    let (x, y, z) = (0.9643 * g(fy + a / 500.0), g(fy), 0.8251 * g(fy - b / 200.0));
    [
        3.1341 * x - 1.6169 * y - 0.4906 * z,
        -0.9788 * x + 1.9161 * y + 0.0335 * z,
        0.0719 * x - 0.2290 * y + 1.4052 * z,
    ]
    .map(to_gam)
}
fn oklab(l: f32, a: f32, b: f32) -> [f32; 3] {
    let c = |v: f32| v * v * v;
    let (l, m, s) = (
        c(l + 0.396_337_8 * a + 0.215_803_76 * b),
        c(l - 0.105_561_346 * a - 0.063_854_17 * b),
        c(l - 0.089_484_18 * a - 1.291_485_5 * b),
    );
    [
        4.076_741_7 * l - 3.307_711_6 * m + 0.230_969_94 * s,
        -1.268_438 * l + 2.609_757_4 * m - 0.341_319_4 * s,
        -0.004_196_086 * l - 0.703_418_6 * m + 1.707_614_7 * s,
    ]
    .map(to_gam)
}
fn rgb_oklab(c: Rgba) -> [f32; 3] {
    let v = [c.r, c.g, c.b].map(|x| to_lin(x as f32 / 255.0));
    let l = (0.412_221_46 * v[0] + 0.536_332_54 * v[1] + 0.051_445_995 * v[2]).cbrt();
    let m = (0.211_903_5 * v[0] + 0.680_699_5 * v[1] + 0.107_396_96 * v[2]).cbrt();
    let s = (0.088_302_46 * v[0] + 0.281_718_85 * v[1] + 0.629_978_7 * v[2]).cbrt();
    [
        0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
        1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
        0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
    ]
}
fn rgb_hsl(c: Rgba) -> [f32; 3] {
    let [r, g, b] = [c.r, c.g, c.b].map(|x| x as f32 / 255.0);
    let (mx, mn) = (r.max(g).max(b), r.min(g).min(b));
    let l = (mx + mn) / 2.0;
    let d = mx - mn;
    if d == 0.0 {
        return [0.0, 0.0, l * 100.0];
    }
    let s = d / (1.0 - (2.0 * l - 1.0).abs());
    let h = if mx == r {
        ((g - b) / d).rem_euclid(6.0)
    } else if mx == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    [h * 60.0, s * 100.0, l * 100.0]
}
fn relative(n: &str, p: &[&str], al: Option<&str>, cur: Rgba, dark: bool) -> Option<Rgba> {
    let base = parse(p.first()?, cur, dark)?;
    let (names, v): ([&str; 3], [f32; 3]) = match n {
        "rgb" | "rgba" => (["r", "g", "b"], [base.r as f32, base.g as f32, base.b as f32]),
        "hsl" | "hsla" => (["h", "s", "l"], rgb_hsl(base)),
        "oklab" => (["l", "a", "b"], rgb_oklab(base)),
        "oklch" => {
            let [l, a, b] = rgb_oklab(base);
            (["l", "c", "h"], [l, a.hypot(b), b.atan2(a).to_degrees().rem_euclid(360.0)])
        }
        _ => return Some(base),
    };
    let ba = base.a as f32 / 255.0;
    let sub = |s: &str| -> String {
        let mut o = String::new();
        let mut id = String::new();
        for ch in s.chars().chain(['\0']) {
            if ch.is_ascii_alphanumeric() || ch == '.' || ch == '%' {
                id.push(ch);
                continue;
            }
            if let Some(i) = names.iter().position(|k| *k == id) {
                o.push_str(&v[i].to_string())
            } else if id == "alpha" {
                o.push_str(&ba.to_string())
            } else {
                o.push_str(&id)
            }
            id.clear();
            if ch != '\0' {
                o.push(ch)
            }
        }
        o
    };
    let q: Vec<String> = p.get(1..4)?.iter().map(|x| sub(x)).collect();
    let c = to_rgb(n, [&q[0], &q[1], &q[2]])?;
    let a = match al {
        Some(a) => num_pct(&sub(a))?,
        None => ba,
    };
    Some(Rgba::f(c[0], c[1], c[2], a))
}
fn mix(a: &str, cur: Rgba, dark: bool) -> Option<Rgba> {
    let v = split(a, b',');
    if v.len() != 3 {
        return None;
    }
    let ok = !v[0].contains("srgb");
    let one = |s: &str| -> Option<(Rgba, Option<f32>)> {
        let mut c = None;
        let mut pc = None;
        for p in parts(s) {
            match number(p) {
                Some((v, "%")) => pc = Some(v / 100.0),
                _ => c = Some(parse(p, cur, dark)?),
            }
        }
        Some((c?, pc))
    };
    let ((c1, p1), (c2, p2)) = (one(v[1])?, one(v[2])?);
    let (p1, p2) = match (p1, p2) {
        (Some(a), Some(b)) => (a, b),
        (Some(a), None) => (a, 1.0 - a),
        (None, Some(b)) => (1.0 - b, b),
        _ => (0.5, 0.5),
    };
    let sum = p1 + p2;
    if sum <= 0.0 {
        return None;
    }
    let mul = sum.min(1.0);
    let (p1, p2) = (p1 / sum, p2 / sum);
    let (a1, a2) = (c1.a as f32 / 255.0, c2.a as f32 / 255.0);
    let al = a1 * p1 + a2 * p2;
    if al == 0.0 {
        return Some(Rgba::TRANSPARENT);
    }
    let m = |x: [f32; 3], y: [f32; 3]| [0, 1, 2].map(|i| (x[i] * a1 * p1 + y[i] * a2 * p2) / al);
    let c = if ok {
        let o = m(rgb_oklab(c1), rgb_oklab(c2));
        oklab(o[0], o[1], o[2])
    } else {
        m([c1.r, c1.g, c1.b].map(|x| x as f32 / 255.0), [c2.r, c2.g, c2.b].map(|x| x as f32 / 255.0))
    };
    Some(Rgba::f(c[0], c[1], c[2], al * mul))
}

static NAMED: &[(&str, u32)] = &[
    ("aliceblue", 0xf0f8ff), ("antiquewhite", 0xfaebd7), ("aqua", 0x00ffff), ("aquamarine", 0x7fffd4), ("azure", 0xf0ffff),
    ("beige", 0xf5f5dc), ("bisque", 0xffe4c4), ("black", 0), ("blanchedalmond", 0xffebcd), ("blue", 0x0000ff),
    ("blueviolet", 0x8a2be2), ("brown", 0xa52a2a), ("burlywood", 0xdeb887), ("cadetblue", 0x5f9ea0), ("chartreuse", 0x7fff00),
    ("chocolate", 0xd2691e), ("coral", 0xff7f50), ("cornflowerblue", 0x6495ed), ("cornsilk", 0xfff8dc), ("crimson", 0xdc143c),
    ("cyan", 0x00ffff), ("darkblue", 0x00008b), ("darkcyan", 0x008b8b), ("darkgoldenrod", 0xb8860b), ("darkgray", 0xa9a9a9),
    ("darkgreen", 0x006400), ("darkgrey", 0xa9a9a9), ("darkkhaki", 0xbdb76b), ("darkmagenta", 0x8b008b), ("darkolivegreen", 0x556b2f),
    ("darkorange", 0xff8c00), ("darkorchid", 0x9932cc), ("darkred", 0x8b0000), ("darksalmon", 0xe9967a), ("darkseagreen", 0x8fbc8f),
    ("darkslateblue", 0x483d8b), ("darkslategray", 0x2f4f4f), ("darkslategrey", 0x2f4f4f), ("darkturquoise", 0x00ced1),
    ("darkviolet", 0x9400d3), ("deeppink", 0xff1493), ("deepskyblue", 0x00bfff), ("dimgray", 0x696969), ("dimgrey", 0x696969),
    ("dodgerblue", 0x1e90ff), ("firebrick", 0xb22222), ("floralwhite", 0xfffaf0), ("forestgreen", 0x228b22), ("fuchsia", 0xff00ff),
    ("gainsboro", 0xdcdcdc), ("ghostwhite", 0xf8f8ff), ("gold", 0xffd700), ("goldenrod", 0xdaa520), ("gray", 0x808080),
    ("green", 0x008000), ("greenyellow", 0xadff2f), ("grey", 0x808080), ("honeydew", 0xf0fff0), ("hotpink", 0xff69b4),
    ("indianred", 0xcd5c5c), ("indigo", 0x4b0082), ("ivory", 0xfffff0), ("khaki", 0xf0e68c), ("lavender", 0xe6e6fa),
    ("lavenderblush", 0xfff0f5), ("lawngreen", 0x7cfc00), ("lemonchiffon", 0xfffacd), ("lightblue", 0xadd8e6), ("lightcoral", 0xf08080),
    ("lightcyan", 0xe0ffff), ("lightgoldenrodyellow", 0xfafad2), ("lightgray", 0xd3d3d3), ("lightgreen", 0x90ee90), ("lightgrey", 0xd3d3d3),
    ("lightpink", 0xffb6c1), ("lightsalmon", 0xffa07a), ("lightseagreen", 0x20b2aa), ("lightskyblue", 0x87cefa), ("lightslategray", 0x778899),
    ("lightslategrey", 0x778899), ("lightsteelblue", 0xb0c4de), ("lightyellow", 0xffffe0), ("lime", 0x00ff00), ("limegreen", 0x32cd32),
    ("linen", 0xfaf0e6), ("magenta", 0xff00ff), ("maroon", 0x800000), ("mediumaquamarine", 0x66cdaa), ("mediumblue", 0x0000cd),
    ("mediumorchid", 0xba55d3), ("mediumpurple", 0x9370db), ("mediumseagreen", 0x3cb371), ("mediumslateblue", 0x7b68ee),
    ("mediumspringgreen", 0x00fa9a), ("mediumturquoise", 0x48d1cc), ("mediumvioletred", 0xc71585), ("midnightblue", 0x191970),
    ("mintcream", 0xf5fffa), ("mistyrose", 0xffe4e1), ("moccasin", 0xffe4b5), ("navajowhite", 0xffdead), ("navy", 0x000080),
    ("oldlace", 0xfdf5e6), ("olive", 0x808000), ("olivedrab", 0x6b8e23), ("orange", 0xffa500), ("orangered", 0xff4500),
    ("orchid", 0xda70d6), ("palegoldenrod", 0xeee8aa), ("palegreen", 0x98fb98), ("paleturquoise", 0xafeeee), ("palevioletred", 0xdb7093),
    ("papayawhip", 0xffefd5), ("peachpuff", 0xffdab9), ("peru", 0xcd853f), ("pink", 0xffc0cb), ("plum", 0xdda0dd), ("powderblue", 0xb0e0e6),
    ("purple", 0x800080), ("rebeccapurple", 0x663399), ("red", 0xff0000), ("rosybrown", 0xbc8f8f), ("royalblue", 0x4169e1),
    ("saddlebrown", 0x8b4513), ("salmon", 0xfa8072), ("sandybrown", 0xf4a460), ("seagreen", 0x2e8b57), ("seashell", 0xfff5ee),
    ("sienna", 0xa0522d), ("silver", 0xc0c0c0), ("skyblue", 0x87ceeb), ("slateblue", 0x6a5acd), ("slategray", 0x708090),
    ("slategrey", 0x708090), ("snow", 0xfffafa), ("springgreen", 0x00ff7f), ("steelblue", 0x4682b4), ("tan", 0xd2b48c), ("teal", 0x008080),
    ("thistle", 0xd8bfd8), ("tomato", 0xff6347), ("turquoise", 0x40e0d0), ("violet", 0xee82ee), ("wheat", 0xf5deb3), ("white", 0xffffff),
    ("whitesmoke", 0xf5f5f5), ("yellow", 0xffff00), ("yellowgreen", 0x9acd32),
];
