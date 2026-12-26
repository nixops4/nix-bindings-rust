//! Nix version parsing and conditional compilation support.

/// Emit [`cargo:rustc-cfg`] directives for Nix version-based conditional compilation.
///
/// Call from build.rs with the Nix version and desired version gates.
///
/// [`cargo:rustc-cfg`]: https://doc.rust-lang.org/cargo/reference/build-scripts.html#rustc-cfg
///
/// # Example
///
/// ```
/// use nix_bindings_util::nix_version::emit_version_cfg;
/// # // Stub system_deps so that we can render a full usage example
/// # mod system_deps {
/// #   pub struct Config;
/// #   impl Config {
/// #     pub fn new() -> Self { Config }
/// #     pub fn probe(self) -> Result<Dependencies, ()> { Ok(Dependencies(Library { version: "2.33.0pre".into() })) }
/// #   }
/// #   pub struct Dependencies(Library);
/// #   impl Dependencies { pub fn get_by_name(&self, _: &str) -> Option<&Library> { Some(&self.0) } }
/// #   pub struct Library { pub version: String }
/// # }
///
/// // Cargo.toml declares the library in [package.metadata.system-deps], e.g. nix-store-c = "2.24"
/// let libs = system_deps::Config::new().probe().unwrap();
/// let nix_version = &libs.get_by_name("nix-store-c").unwrap().version;
/// emit_version_cfg(nix_version, &["2.26", "2.33.0pre", "2.33"]);
/// ```
///
/// Emits `nix_at_least="2.26"` and `nix_at_least="2.33.0pre"` for version 2.33.0pre,
/// usable as `#[cfg(nix_at_least = "2.26")]`.
pub fn emit_version_cfg(nix_version: &str, relevant_versions: &[&str]) {
    // Declare the known versions for cargo check-cfg
    let versions = relevant_versions
        .iter()
        .map(|v| format!("\"{}\"", v))
        .collect::<Vec<_>>()
        .join(",");

    println!(
        "cargo:rustc-check-cfg=cfg(nix_at_least,values({}))",
        versions
    );

    let nix_version = parse_version(nix_version);

    for version_str in relevant_versions {
        let version = parse_version(version_str);
        if nix_version >= version {
            println!("cargo:rustc-cfg=nix_at_least=\"{}\"", version_str);
        }
    }
}

/// Parse a Nix version string into a comparable tuple `(major, minor, patch)`.
///
/// Omitted patch defaults to 0.
/// A pre-release (containing `"pre"`) gets the patch level before it, so that it sorts
/// before the release: -1 for `2.33.0pre`, and 9 for `2.34.10pre`.
/// Anything else after the patch level is ignored, such as the `+1` that Nixpkgs adds to
/// a patched Nix.
///
/// # Examples
///
/// ```
/// use nix_bindings_util::nix_version::parse_version;
///
/// assert_eq!(parse_version("2.26"), (2, 26, 0));
/// assert_eq!(parse_version("2.33.0pre"), (2, 33, -1));
/// assert_eq!(parse_version("2.33"), (2, 33, 0));
/// assert_eq!(parse_version("2.33.1"), (2, 33, 1));
/// assert_eq!(parse_version("2.34.9+1"), (2, 34, 9));
/// assert_eq!(parse_version("2.37pre20261124_e7386085"), (2, 37, -1));
///
/// // Pre-release versions sort before stable
/// assert!(parse_version("2.33.0pre") < parse_version("2.33"));
/// ```
pub fn parse_version(version_str: &str) -> (u32, u32, i32) {
    fn leading_number<T: std::str::FromStr>(s: &str) -> Option<T> {
        s.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()
    }
    let parts = version_str.split('.').collect::<Vec<&str>>();
    let major = parts[0].parse::<u32>().unwrap();
    let minor = leading_number::<u32>(parts[1]).unwrap();
    let patch = parts.get(2).and_then(|s| leading_number(s)).unwrap_or(0);
    let is_pre = version_str.contains("pre");
    (major, minor, if is_pre { patch - 1 } else { patch })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_version() {
        assert_eq!(parse_version("2.26"), (2, 26, 0));
        assert_eq!(parse_version("2.33.0pre"), (2, 33, -1));
        assert_eq!(parse_version("2.33"), (2, 33, 0));
        assert_eq!(parse_version("2.33.1"), (2, 33, 1));
        assert_eq!(parse_version("2.34.9+1"), (2, 34, 9));
        assert_eq!(parse_version("2.37pre20261124_e7386085"), (2, 37, -1));
        assert_eq!(parse_version("2.34.10pre20261201_abcdef12"), (2, 34, 9));
    }

    #[test]
    fn test_version_ordering() {
        // Pre-release versions should sort before stable
        assert!(parse_version("2.33.0pre") < parse_version("2.33"));
        assert!(parse_version("2.33.0pre") < parse_version("2.33.0"));

        // Normal version ordering
        assert!(parse_version("2.26") < parse_version("2.33"));
        assert!(parse_version("2.33") < parse_version("2.33.1"));
    }
}
