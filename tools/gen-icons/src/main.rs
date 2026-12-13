//! Standalone icon generator for the app branding and plugin-host strip.
//!
//! Ported verbatim from the rasterization that used to live in
//! `crates/moiren-app/build.rs` so the committed artifacts under
//! `assets/generated/` stay byte-identical to what the build script produced.
//!
//! Run from the repository root:
//!   cargo run --release --manifest-path tools/gen-icons/Cargo.toml
//!
//! The generator rewrites `assets/generated/manifest.json`, pinning the
//! SHA-256 of every input SVG, every produced file, and this source file.
//! The moiren-app drift-guard test fails when any of the three change
//! without a regeneration and prints that command.

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::ExitCode,
};

use resvg::{tiny_skia, usvg};
use sha2::{Digest, Sha256};

fn render(svg: &str, size: u32) -> tiny_skia::Pixmap {
    let tree = usvg::Tree::from_str(svg, &usvg::Options::default()).expect("valid branding SVG");
    let mut pixels = tiny_skia::Pixmap::new(size, size).expect("icon pixmap");
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(
            size as f32 / tree.size().width(),
            size as f32 / tree.size().height(),
        ),
        &mut pixels.as_mut(),
    );
    pixels
}

fn rgba(pixels: &tiny_skia::Pixmap) -> Vec<u8> {
    pixels
        .pixels()
        .iter()
        .flat_map(|pixel| {
            let straight = pixel.demultiply();
            [
                straight.red(),
                straight.green(),
                straight.blue(),
                straight.alpha(),
            ]
        })
        .collect()
}

// Inno Setup and the Windows loader only surface the 32 px tray/app buffers
// and the multi-size .ico; the remaining sizes live inside the ico's PNG
// payloads, exactly as in the former build script.
const APP_SIZES: [u32; 9] = [16, 20, 24, 32, 40, 48, 64, 128, 256];
const STRIP_SIZES: [u32; 3] = [16, 24, 32];

fn ico_bytes(icon_images: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let mut ico = Vec::new();
    ico.extend_from_slice(&[0, 0, 1, 0]);
    ico.extend_from_slice(&(icon_images.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * icon_images.len() as u32;
    for (size, png) in icon_images {
        ico.extend_from_slice(&[*size as u8, *size as u8, 0, 0]);
        ico.extend_from_slice(&1u16.to_le_bytes());
        ico.extend_from_slice(&32u16.to_le_bytes());
        ico.extend_from_slice(&(png.len() as u32).to_le_bytes());
        ico.extend_from_slice(&offset.to_le_bytes());
        offset += png.len() as u32;
    }
    for (_, png) in icon_images {
        ico.extend_from_slice(png);
    }
    ico
}

fn sha256_file(path: &Path) -> String {
    let bytes = fs::read(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    let digest = Sha256::digest(&bytes);
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        hex.push_str(&format!("{byte:02x}"));
    }
    hex
}

/// Repo-relative posix key of a path under the repository root; the form the
/// manifest uses and the drift guard resolves from the workspace root.
fn repo_key(repo_root: &Path, path: &Path) -> String {
    path.strip_prefix(repo_root)
        .unwrap()
        .to_str()
        .expect("repo-relative path is valid UTF-8")
        .replace('\\', "/")
}

/// Reads one SVG and returns its text with the manifest entry pinning the
/// bytes just read.
fn read_input(repo_root: &Path, path: &Path) -> Result<(String, (String, String)), String> {
    let text = fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    Ok((text, (repo_key(repo_root, path), sha256_file(path))))
}

// Hand-rolled JSON keeps the tool's dependency set to resvg + sha2; the shape
// is consumed by the moiren-app drift-guard test and is stable.
struct Manifest {
    inputs: Vec<(String, String)>,
    outputs: Vec<(String, String)>,
    generator: (String, String),
}

impl Manifest {
    fn to_json(&self) -> String {
        fn table(entries: &[(String, String)]) -> String {
            entries
                .iter()
                .map(|(k, v)| format!("    {k:?}: {v:?}"))
                .collect::<Vec<_>>()
                .join(",\n")
        }
        let (gk, gv) = &self.generator;
        let mut s = String::from("{\n  \"inputs\": {\n");
        s.push_str(&table(&self.inputs));
        s.push_str("\n  },\n  \"outputs\": {\n");
        s.push_str(&table(&self.outputs));
        s.push_str("\n  },\n  \"generator\": {\n");
        s.push_str(&format!("    {gk:?}: {gv:?}\n"));
        s.push_str("  }\n}\n");
        s
    }
}

fn run() -> Result<(), String> {
    let manifest_dir = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").ok_or(
        "CARGO_MANIFEST_DIR is not set; run through cargo",
    )?);
    // tools/gen-icons -> repo root; ".." components resolve fine in the OS,
    // and every derived path stays under this prefix for strip_prefix.
    let repo_root = manifest_dir.join("../..");
    let logos = repo_root.join("assets/logos");
    let strip_icons = repo_root.join("crates/moiren-app/assets/icons");
    let out_root = repo_root.join("assets/generated");
    let out_app = out_root.join("app");
    let out_strip = out_root.join("plugin-host");
    fs::create_dir_all(&out_app).map_err(|e| format!("create {}: {e}", out_app.display()))?;
    fs::create_dir_all(&out_strip).map_err(|e| format!("create {}: {e}", out_strip.display()))?;

    let light_svg = logos.join("moiren-2c-mark-light.svg");
    let dark_svg = logos.join("moiren-2c-mark-dark.svg");
    let (light, light_entry) = read_input(&repo_root, &light_svg)?;
    let (dark, dark_entry) = read_input(&repo_root, &dark_svg)?;
    // Inputs are pinned where they are read: nothing reaches the artifacts
    // without a manifest entry.
    let mut inputs: Vec<(String, String)> = vec![light_entry, dark_entry];
    // The app variant gets an opaque rounded square behind the mark so taskbar
    // icons survive light backgrounds; identical to the build-script rule.
    let app = light.replacen(
        '>',
        "><rect x=\"8\" y=\"8\" width=\"240\" height=\"240\" rx=\"48\" fill=\"#F5F3EE\"/>",
        1,
    );

    let mut outputs: Vec<(String, String)> = Vec::new();
    let mut record = |path: &Path| {
        outputs.push((repo_key(&repo_root, path), sha256_file(path)));
    };

    let mut icon_images = Vec::new();
    for size in APP_SIZES {
        for (name, source) in [("tray-light", &light), ("tray-dark", &dark), ("app", &app)] {
            let pixels = render(source, size);
            if size == 32 {
                let path = out_app.join(format!("{name}-32.rgba"));
                fs::write(&path, rgba(&pixels)).map_err(|e| format!("write {}: {e}", path.display()))?;
                record(&path);
            }
            if name == "app" {
                icon_images.push((size, pixels.encode_png().expect("png encode")));
            }
        }
    }
    let icon_path = out_app.join("moiren.ico");
    fs::write(&icon_path, ico_bytes(&icon_images))
        .map_err(|e| format!("write {}: {e}", icon_path.display()))?;
    record(&icon_path);

    // Plugin editor strip icons (Tabler). White strokes so the Win32 blit can
    // tint them to any theme color at draw time.
    for (name, file) in [
        ("plugin-pin", "pin.svg"),
        ("plugin-maximize", "arrows-maximize.svg"),
        ("plugin-minimize", "arrows-minimize.svg"),
        ("plugin-close", "x.svg"),
    ] {
        let path = strip_icons.join(file);
        let (svg, entry) = read_input(&repo_root, &path)?;
        inputs.push(entry);
        let svg = svg.replace("currentColor", "#FFFFFF");
        for size in STRIP_SIZES {
            let out = out_strip.join(format!("{name}-{size}.rgba"));
            fs::write(&out, rgba(&render(&svg, size)))
                .map_err(|e| format!("write {}: {e}", out.display()))?;
            record(&out);
        }
    }

    let generator_source = manifest_dir.join("src/main.rs");
    let manifest = Manifest {
        inputs,
        outputs,
        generator: (
            "tools/gen-icons/src/main.rs".to_string(),
            sha256_file(&generator_source),
        ),
    };
    let manifest_path = out_root.join("manifest.json");
    fs::write(&manifest_path, manifest.to_json())
        .map_err(|e| format!("write {}: {e}", manifest_path.display()))?;
    println!(
        "generated {} pinned files under {}",
        manifest.inputs.len() + manifest.outputs.len() + 1,
        out_root.display()
    );
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("gen-icons: {e}");
            ExitCode::FAILURE
        }
    }
}
