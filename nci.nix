{
  perSystem =
    { config, pkgs, ... }:
    let
      cfg = config.nix-bindings-rust;
    in
    {
      # https://flake.parts/options/nix-cargo-integration
      nci.projects.nix-bindings = {
        path = ./.;
        drvConfig = {
          imports = [
            # Downstream projects import this into depsDrvConfig instead
            cfg.nciBuildConfig
          ];
          # Extra settings for running the tests
          mkDerivation = {
            # Prepare the environment for Nix to work.
            # Nix does not provide a suitable environment for running itself in
            # the sandbox - not by default. We configure it to use a temporary store.
            preCheck = ''
              # nix needs a home directory
              export HOME="$(mktemp -d $TMPDIR/home.XXXXXX)"

              # configure a temporary store
              store_data=$(mktemp -d $TMPDIR/store-data.XXXXXX)
              ${
                # Nix cannot build in a relocated store on macOS. Elsewhere, use one to test `Store::real_path`.
                if pkgs.stdenv.hostPlatform.isDarwin then
                  ''
                    echo "Configuring alternative store at $store_data..."
                    export NIX_REMOTE=local
                    export NIX_STORE_DIR="$store_data/nix/store"
                  ''
                else
                  ''
                    echo "Configuring relocated store at $store_data..."
                    export NIX_REMOTE="$store_data"
                  ''
              }
              export NIX_BUILD_HOOK=
              export NIX_CONF_DIR=$store_data/etc
              export NIX_LOCALSTATE_DIR=$store_data/nix/var
              export NIX_LOG_DIR=$store_data/nix/var/log/nix
              export NIX_STATE_DIR=$store_data/nix/var/nix

              # Create nix.conf with experimental features enabled
              mkdir -p "$NIX_CONF_DIR"
              echo "experimental-features = ca-derivations flakes" > "$NIX_CONF_DIR/nix.conf"

              # Init ahead of time, because concurrent initialization is flaky
              ${cfg.nixPackage}/bin/nix-store --init

              echo "Store initialized."
            '';
          };
        };
      };
      nci.crates.nix-bindings-store =
        let
          addHarmoniaProfile = ''
            cat >> Cargo.toml <<'EOF'

            [profile.harmonia]
            inherits = "release"
            EOF
          '';
        in
        {
          profiles.harmonia = {
            features = [ "harmonia" ];
            runTests = true;
            # Add harmonia profile to Cargo.toml for both deps and main builds
            depsDrvConfig.mkDerivation.postPatch = addHarmoniaProfile;
            drvConfig.mkDerivation.postPatch = addHarmoniaProfile;
          };
        };
    };
}
