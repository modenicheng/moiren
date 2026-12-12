fn main() {
    // The rust-i18n macro embeds the locale catalogs without emitting a
    // rerun trigger, so editing a yml alone would not rebuild the crate.
    println!("cargo:rerun-if-changed=locales");
}
