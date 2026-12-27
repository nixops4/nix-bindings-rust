# Checks with old versions of Nix. `nix flake check` does not run them, to keep the dev cycle quick.
{
  config,
  inputs,
  lib,
  ...
}:
{
  imports = [
    (inputs.flake-parts.lib.mkTransposedPerSystemModule {
      name = "compatChecks";
      option = lib.mkOption {
        type = lib.types.lazyAttrsOf lib.types.package;
        default = { };
      };
      file = ./compat-checks.nix;
    })
  ];

  perSystem =
    { system, ... }:
    let
      # With each of these versions, we compile code that the other checks leave out,
      # such as nix-bindings-expr/src/primop/compat.rs.
      versions = {
        nix_2_24 = inputs.nixos-24_11.legacyPackages.${system}.nixVersions.nix_2_24;
        nix_2_33 = inputs.nixos-25_11.legacyPackages.${system}.nixVersions.nix_2_33;
      };

      # The checks of a flake that imports `modules.flake.default`
      checksWith =
        nixPackage:
        (inputs.flake-parts.lib.mkFlake { inherit inputs; } {
          systems = [ system ];
          imports = [ inputs.self.modules.flake.default ];
          perSystem.nix-bindings-rust.nixPackage = nixPackage;
        }).checks.${system};
    in
    {
      compatChecks = lib.concatMapAttrs (
        version: nixPackage:
        lib.concatMapAttrs (name: check: { "${version}-${name}" = check; }) (checksWith nixPackage)
      ) versions;
    };

  # Only on one system, to keep it quick
  herculesCI.onPush.compatChecks.outputs = config.flake.compatChecks.x86_64-linux;
}
