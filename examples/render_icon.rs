//! Rasterises an SVG to a square PNG: `render_icon <in.svg> <out.png> <px>`.
//! Used by `scripts/make-icon` to build the app's `.icns`.

use resvg::{tiny_skia, usvg};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [input, output, px] = args.as_slice() else {
        eprintln!("usage: render_icon <in.svg> <out.png> <px>");
        std::process::exit(2);
    };
    let px: u32 = px.parse().expect("px must be a number");
    let data = std::fs::read(input).expect("read svg");
    let tree = usvg::Tree::from_data(&data, &usvg::Options::default()).expect("parse svg");
    let mut pixmap = tiny_skia::Pixmap::new(px, px).expect("pixmap");
    let scale = px as f32 / tree.size().width().max(tree.size().height());
    resvg::render(&tree, tiny_skia::Transform::from_scale(scale, scale), &mut pixmap.as_mut());
    pixmap.save_png(output).expect("write png");
}
