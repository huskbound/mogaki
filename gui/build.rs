use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    slint_build::compile("gui/ui/app.slint").expect("the window's markup compiles");
    if std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "windows") {
        windows_details();
        // Of Windows' own libraries, those that the program names in its file are taken from System32 only (0x800), and
        // not first from the program's folder, which can be one for downloads.
        println!("cargo:rustc-link-arg-bins=/DEPENDENTLOADFLAG:0x800");
        // On the network or on a removable disk, Windows reads the whole program into memory before it runs. It would
        // otherwise read each part when that is first needed, and end the program if it can't.
        println!("cargo:rustc-link-arg-bins=/SWAPRUN:NET");
        println!("cargo:rustc-link-arg-bins=/SWAPRUN:CD");
    }
}

/// The sizes of the icon in pixels, for the usual scales of a screen. Windows scales the icon for any other size,
/// which is less sharp.
const ICON_SIZES: [u32; 8] = [16, 20, 24, 32, 40, 48, 64, 256];

/// Puts the icon into the program, and the details that the file's properties and the Task Manager show.
fn windows_details() {
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("cargo sets it"));
    std::fs::write(out.join("mogaki.ico"), icon()).expect("the icon can be written");
    let version = std::env::var("CARGO_PKG_VERSION").expect("cargo sets it");
    // Without what a version such as 1.0.0-beta.1 has after its three numbers.
    let numbers = ["MAJOR", "MINOR", "PATCH"].map(|part| std::env::var(format!("CARGO_PKG_VERSION_{part}")).expect("cargo sets it")).join(",");
    let licence = std::fs::read_to_string(source("LICENSE-EXCEPTION.txt")).expect("LICENSE-EXCEPTION.txt can be read");
    let copyright = licence.lines().find(|line| line.starts_with("Copyright (C) ")).expect("LICENSE-EXCEPTION.txt has the copyright line");
    // Between quotation marks, one of the text's own is written twice.
    let copyright = copyright.replace('"', "\"\"");
    // The icon's number is the one that gui/src/main.rs asks for.
    let details = format!(
        r#"1 ICON "mogaki.ico"
1 VERSIONINFO
FILEVERSION {numbers},0
PRODUCTVERSION {numbers},0
FILEOS 0x40004
FILETYPE 0x1
{{
    BLOCK "StringFileInfo"
    {{
        BLOCK "040904B0"
        {{
            VALUE "FileDescription", "Mogaki GPU Stress Test"
            VALUE "FileVersion", "{version}"
            VALUE "InternalName", "mogaki"
            VALUE "LegalCopyright", "{copyright}"
            VALUE "OriginalFilename", "mogaki.exe"
            VALUE "ProductName", "Mogaki GPU Stress Test"
            VALUE "ProductVersion", "{version}"
        }}
    }}
    BLOCK "VarFileInfo"
    {{
        VALUE "Translation", 0x409, 1200
    }}
}}
"#
    );
    std::fs::write(out.join("mogaki.rc"), details).expect("the program's details can be written");
    // LLVM's resource compiler or Microsoft's. LLVM's would need clang for #include and #define, which aren't used.
    // 65001 is the number of UTF-8.
    let compilers: [(&str, &[&str]); 2] = [("llvm-rc", &["-no-preprocess"]), ("rc", &[])];
    let compiled = compilers.iter().find_map(|(compiler, more)| Command::new(compiler).current_dir(&out).args(*more).args(["/c", "65001", "/fo", "mogaki.res", "mogaki.rc"]).status().ok());
    match compiled {
        Some(ended) if ended.success() => println!("cargo:rustc-link-arg-bins={}", out.join("mogaki.res").display()),
        Some(ended) => panic!("the icon and the program's details couldn't be compiled: {ended}"),
        None => panic!("a program for Windows needs llvm-rc (of the package llvm) or Microsoft's rc, for its icon"),
    }
}

/// A source file. The program is built again when it changes.
fn source(path: &str) -> &Path {
    println!("cargo:rerun-if-changed={path}");
    Path::new(path)
}

/// The icon file: a list of the pictures, then the pictures.
fn icon() -> Vec<u8> {
    let [face, small] = ["gui/ui/mogaki.svg", "gui/ui/mogaki-small.svg"].map(|path| {
        let drawing = std::fs::read(source(path)).expect("the drawing can be read");
        resvg::usvg::Tree::from_data(&drawing, &Default::default()).expect("the drawing is an SVG")
    });
    let pictures = ICON_SIZES.map(|size| picture(if size <= 24 { &small } else { &face }, size));
    let mut file = [0u16, 1, pictures.len() as u16].map(u16::to_le_bytes).concat();
    let mut at = file.len() + 16 * pictures.len();
    for (size, picture) in ICON_SIZES.iter().zip(&pictures) {
        // 256 is written as 0.
        file.extend([*size as u8, *size as u8, 0, 0]);
        file.extend([1u16, 32].map(u16::to_le_bytes).concat());
        file.extend([picture.len() as u32, at as u32].map(u32::to_le_bytes).concat());
        at += picture.len();
    }
    file.extend(pictures.concat());
    file
}

/// The drawing at this size in the format of an icon file: the largest as a PNG, the others as plain pixels.
fn picture(drawing: &resvg::usvg::Tree, size: u32) -> Vec<u8> {
    let mut drawn = resvg::tiny_skia::Pixmap::new(size, size).expect("the size isn't 0");
    let scale = size as f32 / drawing.size().width();
    resvg::render(drawing, resvg::tiny_skia::Transform::from_scale(scale, scale), &mut drawn.as_mut());
    let pixels: Vec<_> = drawn.pixels().iter().map(|pixel| pixel.demultiply()).collect();
    let mut picture = Vec::new();
    if size == 256 {
        let mut png = png::Encoder::new(&mut picture, size, size);
        png.set_color(png::ColorType::Rgba);
        let rgba: Vec<u8> = pixels.iter().flat_map(|p| [p.red(), p.green(), p.blue(), p.alpha()]).collect();
        png.write_header().and_then(|mut png| png.write_image_data(&rgba)).expect("the picture fits its size");
        return picture;
    }
    // A bitmap's header. Its height counts the colours and the mask that follows them, which only Windows before XP
    // uses. It is empty here.
    picture.extend([40, size, 2 * size].map(u32::to_le_bytes).concat());
    picture.extend([1u16, 32].map(u16::to_le_bytes).concat());
    picture.extend([0u8; 24]);
    // From the lowest row up.
    for row in pixels.chunks(size as usize).rev() {
        picture.extend(row.iter().flat_map(|p| [p.blue(), p.green(), p.red(), p.alpha()]));
    }
    picture.extend(vec![0u8; (size.div_ceil(32) * 4 * size) as usize]);
    picture
}
