fn main() {
    // Windows 11 24H2 and later then start the daemon at sign-in without a console window.
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        embed_manifest::embed_manifest_file("iroh-share.exe.manifest").expect("embed the manifest");
    }
    println!("cargo:rerun-if-changed=iroh-share.exe.manifest");
}
