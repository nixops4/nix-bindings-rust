use nix_bindings_util::nix_version::emit_version_cfg;

fn main() {
    let libs = system_deps::Config::new().probe().unwrap();
    let nix_version = &libs.get_by_name("nix-expr-c").unwrap().version;
    emit_version_cfg(
        nix_version,
        &["2.26", "2.32", "2.34.0pre", "2.34.1", "2.36.0pre"],
    );
}
