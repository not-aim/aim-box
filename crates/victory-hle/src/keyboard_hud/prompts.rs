//! Keyboard labels for the existing Scaleform prompt sprites.
//! Sprite discovery/replacement adapted from PR #937 at 812e721d,
//! originally Marvisak/VIctory PR #3399 by anoyarou (GPL-3.0-or-later).
//! The font and key-label layout below are local; no downloaded art.

use std::collections::{HashMap,HashSet};
use super::swf;

pub(super) const BUTTONS: &[(u32, &str)] = &[
    (30, "A"), (31, "B"), (32, "X"), (33, "Y"), (34, "LB"),
    (35, "LT"), (36, "RB"), (37, "RT"), (39, "View"),
];
const SUFFIX: &str = ".input_icons.Main_Button_";

pub(super) fn names(movie: &[u8]) -> Option<HashMap<u32, u16>> {
    if !swf::is_movie(movie) || swf::declared_len(movie)? != movie.len() { return None; }
    let mut out = HashMap::new();
    for tag in swf::movie_tags(movie)? {
        if matches!(tag.code, swf::SYMBOL_CLASS | swf::EXPORT_ASSETS) {
            for (id, name) in swf::symbol_names(&movie[tag.body])? {
                if let Some((_, number)) = name.rsplit_once(SUFFIX) {
                    let number = number.parse().ok()?;
                    if let Some(previous) = out.insert(number, id) {
                        if previous != id { return None; }
                    }
                }
            }
        }
    }
    BUTTONS.iter().all(|(n, _)| out.contains_key(n)).then_some(out)
}

pub(super) fn label(key: Option<u8>) -> String {
    let Some(key) = key else { return "NONE".into(); };
    match key {
        b'A'..=b'Z' | b'0'..=b'9' => char::from(key).to_string(),
        1 => "M1".into(), 2 => "M2".into(), 4 => "M3".into(),
        5 => "M4".into(), 6 => "M5".into(),
        8 => "BKSP".into(), 9 => "TAB".into(), 13 => "ENTER".into(),
        16 | 0xa0 | 0xa1 => "SHIFT".into(),
        17 | 0xa2 | 0xa3 => "CTRL".into(),
        18 | 0xa4 | 0xa5 => "ALT".into(), 27 => "ESC".into(),
        32 => "SPACE".into(), 37 => "LEFT".into(), 38 => "UP".into(),
        39 => "RIGHT".into(), 40 => "DOWN".into(),
        0x70..=0x87 => format!("F{}", key - 0x6f),
        _ => format!("{:02X}", key),
    }
}

// A compact 5x7 font. Rows contain five low bits, leftmost first.
fn glyph(c: u8) -> [u8; 7] {
    match c {
        b'A' => [14,17,17,31,17,17,17], b'B' => [30,17,17,30,17,17,30],
        b'C' => [14,17,16,16,16,17,14], b'D' => [30,17,17,17,17,17,30],
        b'E' => [31,16,16,30,16,16,31], b'F' => [31,16,16,30,16,16,16],
        b'G' => [14,17,16,23,17,17,15], b'H' => [17,17,17,31,17,17,17],
        b'I' => [14,4,4,4,4,4,14], b'J' => [7,2,2,2,18,18,12],
        b'K' => [17,18,20,24,20,18,17], b'L' => [16,16,16,16,16,16,31],
        b'M' => [17,27,21,21,17,17,17], b'N' => [17,25,21,19,17,17,17],
        b'O' => [14,17,17,17,17,17,14], b'P' => [30,17,17,30,16,16,16],
        b'Q' => [14,17,17,17,21,18,13], b'R' => [30,17,17,30,20,18,17],
        b'S' => [15,16,16,14,1,1,30], b'T' => [31,4,4,4,4,4,4],
        b'U' => [17,17,17,17,17,17,14], b'V' => [17,17,17,17,17,10,4],
        b'W' => [17,17,17,21,21,21,10], b'X' => [17,17,10,4,10,17,17],
        b'Y' => [17,17,10,4,4,4,4], b'Z' => [31,1,2,4,8,16,31],
        b'0' => [14,17,19,21,25,17,14], b'1' => [4,12,4,4,4,4,14],
        b'2' => [14,17,1,2,4,8,31], b'3' => [30,1,1,14,1,1,30],
        b'4' => [2,6,10,18,31,2,2], b'5' => [31,16,16,30,1,1,30],
        b'6' => [14,16,16,30,17,17,14], b'7' => [31,1,2,4,8,8,8],
        b'8' => [14,17,17,14,17,17,14], b'9' => [14,17,17,15,1,1,14],
        _ => [0; 7],
    }
}

/// Rectangles fitted to the frame, with adjacent pixels merged in both axes.
/// All coordinates are bounded by the checked source frame's bounds.
pub(super) fn lettering(text: &str, bounds: [i32; 4]) -> Vec<swf::Edge> {
    let [x0, x1, y0, y1] = bounds.map(f64::from);
    // Standard keyboard symbols save space and vertices in the fixed-size
    // prompt asset. The metadata/preview still names the full key.
    let symbol: Option<(Vec<(f64,f64)>,f64)> = match text {
        "SHIFT" => Some((vec![(2.,7.),(5.,7.),(5.,4.),(7.,4.),(3.5,0.),(0.,4.),(2.,4.)],7.)),
        "SPACE" => Some((vec![(0.,0.),(1.,0.),(1.,3.),(6.,3.),(6.,0.),(7.,0.),(7.,4.),(0.,4.)],4.)),
        _ => None,
    };
    if let Some((mut points,height)) = symbol {
        let area: f64 = (0..points.len()).map(|i| {let (a,b)=(points[i],points[(i+1)%points.len()]);a.0*b.1-b.0*a.1}).sum();
        if area<0. {points.reverse();}
        let scale=((x1-x0)*0.65/7.).min((y1-y0)*0.48/height);
        let x=(x0+x1-7.*scale)/2.;
        let y=(y0+y1-height*scale)/2.;
        let p:Vec<_>=points.into_iter().map(|(a,b)|((x+a*scale).round() as i32,(y+b*scale).round() as i32)).collect();
        return (0..p.len()).map(|i|swf::Edge {from:p[i],to:p[(i+1)%p.len()],ctrl:None,fill0:1,fill1:0,line:0,moved:i==0}).collect();
    }
    let wide = text.len() * 6 - 1;
    let scale = ((x1 - x0) * 0.76 / wide as f64).min((y1 - y0) * 0.44 / 7.0);
    let x = (x0 + x1 - scale * wide as f64) / 2.0;
    let y = (y0 + y1 - scale * 7.0) / 2.0;
    let mut edges = Vec::new();
    for (i, c) in text.bytes().enumerate() {
        let rows = glyph(c);
        let mut used = [[false;5];7];
        for (row, bits) in rows.iter().copied().enumerate() {
            let mut col = 0;
            while col < 5 {
                if used[row][col] || bits & (1 << (4 - col)) == 0 { col += 1; continue; }
                let start = col;
                while col < 5 && !used[row][col] && bits & (1 << (4 - col)) != 0 { col += 1; }
                let mut height=1;
                while row+height<7 && (start..col).all(|x|!used[row+height][x] && rows[row+height] & (1<<(4-x))!=0) {height+=1;}
                for strip in &mut used[row..row+height] {for cell in &mut strip[start..col] {*cell=true;}}
                let point = |a: usize, b: usize| ((x + (i * 6 + a) as f64 * scale).round() as i32, (y + b as f64 * scale).round() as i32);
                let p = [point(start,row),point(col,row),point(col,row+height),point(start,row+height)];
                for n in 0..4 {
                    edges.push(swf::Edge { from:p[n],to:p[(n+1)%4],ctrl:None,fill0:1,fill1:0,line:0,moved:n==0 });
                }
            }
        }
    }
    edges
}

pub(super) struct Rebuilt {
    pub movie: Vec<u8>,
    pub labels: Vec<(String, String)>,
    pub preview: String,
}

pub(super) fn rebuild(movie: &[u8], keys: &[(String, Option<u8>)]) -> Result<Rebuilt, String> {
    let names = names(movie).ok_or("not the known prompt movie")?;
    let tags = swf::movie_tags(movie).ok_or("invalid movie tags")?;
    let mut shapes = HashMap::new();
    let mut sprites = HashMap::new();
    for tag in &tags {
        if swf::is_shape(tag.code) {
            let s = swf::parse_shape(tag.code, &movie[tag.body.clone()]).ok_or("unsupported shape")?;
            if s.bounds.iter().any(|v| v.unsigned_abs() > 1 << 20) { return Err("unreasonable shape bounds".into()); }
            shapes.insert(s.id, s);
        } else if tag.code == swf::DEFINE_SPRITE {
            let (id, places) = swf::sprite_places(movie, tag.body.clone()).ok_or("invalid sprite")?;
            sprites.insert(id, places);
        }
    }
    let target_sprites:HashSet<_>=BUTTONS.iter().map(|(n,_)|names[n]).collect();
    let protected:HashSet<_>=sprites.iter().filter(|(id,_)|!target_sprites.contains(id))
        .flat_map(|(_,places)|places.iter().filter_map(|p|p.character)).collect();
    let label_ids:HashSet<_>=target_sprites.iter().filter_map(|id|sprites.get(id)?.last()?.character).collect();
    let frame_ids:HashSet<_>=target_sprites.iter().filter_map(|id|sprites.get(id)?.first()?.character).collect();
    let mut replacements = HashMap::new();
    let mut labels = Vec::new();
    let mut preview = String::from("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"960\" height=\"400\" viewBox=\"0 0 960 400\"><rect width=\"960\" height=\"400\" fill=\"#171b24\"/><text x=\"30\" y=\"35\" fill=\"white\" font-family=\"sans-serif\" font-size=\"20\">Keyboard HUD candidate: generated glyph preview</text>");
    for (index, &(number, action)) in BUTTONS.iter().enumerate() {
        let places = sprites.get(&names[&number]).ok_or("a prompt is not a sprite")?;
        let shape = |n:usize| -> Result<&swf::Shape,String> {
            let id = places.iter().rev().nth(n).and_then(|p|p.character).ok_or("missing prompt part")?;
            shapes.get(&id).ok_or_else(|| "prompt part is not a shape".into())
        };
        let top = shape(0)?;
        let frame = shape(places.len().checked_sub(1).ok_or("empty sprite")?)?;
        let bounds = frame.bounds;
        if bounds[1] <= bounds[0] || bounds[3] <= bounds[2] { return Err("empty frame".into()); }
        let key = keys.iter().find(|(name,_)| name.eq_ignore_ascii_case(action)).and_then(|(_,k)|*k);
        let text = label(key);
        let keycap = !protected.contains(&frame.id);
        let color = if keycap {[14,17,22,255]} else {match top.fills.first() { Some(swf::Fill::Solid(c)) => *c, _ => return Err("non-solid lettering".into()) }};
        let edges = lettering(&text,bounds);
        let mut put = |id, bytes| -> Result<(),String> {
            if let Some(previous) = replacements.insert(id, bytes) {
                if replacements.get(&id) != Some(&previous) { return Err("shared shape would get conflicting labels".into()); }
            }
            Ok(())
        };
        put(top.id,swf::define_shape3(top.id,color,&edges))?;
        // Simple keycaps replace only background art exclusively used by
        // these prompts. Shared art used by another sprite stays intact.
        if keycap {
            let [x0,x1,y0,y1]=bounds;
            let p=[(x0,y0),(x1,y0),(x1,y1),(x0,y1)];
            let cap:Vec<_>=(0..4).map(|i|swf::Edge {from:p[i],to:p[(i+1)%4],ctrl:None,fill0:1,fill1:0,line:0,moved:i==0}).collect();
            put(frame.id,swf::define_shape3(frame.id,[244,246,249,255],&cap))?;
            for part in places.iter().filter_map(|p|p.character) {
                if !protected.contains(&part) && !label_ids.contains(&part) && !frame_ids.contains(&part) {
                    put(part,swf::define_shape3(part,color,&[]))?;
                }
            }
        }
        // Triggers have two old letter shapes. The complete new label is
        // in the top shape; erase the other letter, preserving the sprite.
        if matches!(number,35|37) {
            let left = shape(1)?;
            if places.len() < 3 { return Err("unknown trigger layout".into()); }
            put(left.id,swf::define_shape3(left.id,color,&[]))?;
        }
        let (px,py) = (30 + index%3*310,70 + index/3*105);
        preview.push_str(&format!("<g transform=\"translate({px} {py})\"><text y=\"8\" fill=\"#aeb8ca\" font-family=\"sans-serif\" font-size=\"16\">{action}: {text}</text><rect x=\"0\" y=\"22\" width=\"270\" height=\"58\" rx=\"9\" fill=\"white\"/>"));
        let sx = 240.0 / f64::from(bounds[1]-bounds[0]);
        let sy = 48.0 / f64::from(bounds[3]-bounds[2]);
        let s = sx.min(sy);
        let tx = 135.0 - f64::from(bounds[0]+bounds[1])*s/2.0;
        let ty = 51.0 - f64::from(bounds[2]+bounds[3])*s/2.0;
        preview.push_str(&format!("<g transform=\"translate({tx:.4} {ty:.4}) scale({s:.6})\" fill=\"black\">"));
        let mut path=String::new();
        for edge in &edges {
            if edge.moved {path.push_str(&format!("M{} {} ",edge.from.0,edge.from.1));}
            path.push_str(&format!("L{} {} ",edge.to.0,edge.to.1));
        }
        preview.push_str(&format!("<path d=\"{path}\"/>"));
        preview.push_str("</g></g>");
        labels.push((action.to_owned(),text));
    }
    preview.push_str("<text x=\"30\" y=\"390\" fill=\"#aeb8ca\" font-family=\"sans-serif\" font-size=\"14\">M1/M2 = mouse buttons. Primary binding shown. Restart after rebinding. Not an in-game capture.</text></svg>");
    let rebuilt = swf::replace_shapes(movie,&replacements).ok_or("could not replace shapes")?;
    let new_len=rebuilt.len();
    let rebuilt = swf::with_length(rebuilt,movie.len()).ok_or_else(||format!("new glyphs exceed the entry's original length ({new_len} > {})",movie.len()))?;
    let after = swf::movie_tags(&rebuilt).ok_or("rebuilt tags are invalid")?;
    if tags.len()!=after.len() { return Err("tag count changed".into()); }
    for (before,after) in tags.iter().zip(after.iter()) {
        let changed = if swf::is_shape(before.code) {
            !swf::is_shape(after.code) || movie.get(before.body.start..before.body.start+2)!=rebuilt.get(after.body.start..after.body.start+2)
        } else {
            before.code!=after.code || movie[before.start..before.body.end]!=rebuilt[after.start..after.body.end]
        };
        if changed {
            return Err("a non-shape tag changed".into());
        }
    }
    Ok(Rebuilt {movie:rebuilt,labels,preview})
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn keyboard_labels_cover_named_mouse_modifier_and_function_keys() {
        assert_eq!(label(Some(1)),"M1");
        assert_eq!(label(Some(0xa2)),"CTRL");
        assert_eq!(label(Some(0x87)),"F24");
        assert_eq!(label(Some(0xba)),"BA");
        assert_eq!(label(None),"NONE");
        for key in 0..=255 { assert!(label(Some(key)).bytes().all(|c|c.is_ascii_alphanumeric())); }
    }
    #[test]
    fn all_label_geometry_stays_inside_its_source_frame() {
        for text in ["SHIFT","SPACE","M1","M2","NONE","F24","ENTER"] {
            let edges=lettering(text,[-500,500,-400,400]);
            assert!(!edges.is_empty());
            assert!(edges.iter().all(|e|[e.from,e.to].iter().all(|&(x,y)|(-500..=500).contains(&x)&&(-400..=400).contains(&y))));
        }
    }
}
