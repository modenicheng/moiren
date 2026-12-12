use std::{env, fs, path::PathBuf};

fn main() {
    let manifest_dir =
        PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR"));
    // Icon bytes are pre-rendered by tools/gen-icons into assets/generated
    // (committed to the repository); the build script only embeds them, so
    // the ~80-crate resvg build-dependency tree stays out of the root
    // Cargo.lock entirely.
    let generated = manifest_dir.join("../../assets/generated");
    println!("cargo:rerun-if-changed={}", generated.display());
    // The rust-i18n macro embeds the locale catalogs without emitting a
    // rerun trigger, so editing a yml alone would not rebuild the crate.
    println!("cargo:rerun-if-changed=locales");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let out = PathBuf::from(env::var_os("OUT_DIR").expect("cargo sets OUT_DIR"));
        // The ".." segments resolve fine for the resource compiler; keeping
        // them avoids the UNC prefix that canonicalize adds on Windows.
        let icon = manifest_dir.join("../../assets/generated/app/moiren.ico");
        let resource = out.join("moiren.rc");
        fs::write(
            &resource,
            format!(
                "1 ICON \"{}\"\n",
                icon.display().to_string().replace('\\', "/")
            ),
        )
        .unwrap();
        embed_resource::compile_for_everything(&resource, embed_resource::NONE)
            .manifest_optional()
            .unwrap();
    }
}
