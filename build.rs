use resvg::{
    tiny_skia,
    usvg::{Options, Tree, TreeParsing},
};
use std::{env, fs, path::PathBuf};

fn main() {
    // Only the alpha mask ships with the app. Tint it at draw time for each theme.
    println!("cargo:rerun-if-changed=src/ui/icons.svg");
    let svg = Tree::from_data(include_bytes!("src/ui/icons.svg"), &Options::default())
        .expect("invalid icon sheet");
    let size = svg.size.to_int_size();
    let mut image = tiny_skia::Pixmap::new(size.width(), size.height()).unwrap();
    resvg::Tree::from_usvg(&svg).render(Default::default(), &mut image.as_mut());
    let mask: Vec<_> = image.pixels().iter().map(|pixel| pixel.alpha()).collect();
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fs::write(out.join("icons.alpha"), mask).unwrap();
}
