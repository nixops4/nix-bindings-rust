{
  description = "dependencies only";
  inputs = {
    pre-commit-hooks-nix.url = "github:cachix/pre-commit-hooks.nix";
    pre-commit-hooks-nix.inputs.nixpkgs.follows = "";
    hercules-ci-effects.url = "github:hercules-ci/hercules-ci-effects";
    treefmt-nix.url = "github:numtide/treefmt-nix";
    treefmt-nix.inputs.nixpkgs.follows = "";
    # For testing with old versions of Nix
    nixos-24_11.url = "github:NixOS/nixpkgs/nixos-24.11";
    nixos-25_11.url = "github:NixOS/nixpkgs/nixos-25.11";
  };
  outputs = { ... }: { };
}
