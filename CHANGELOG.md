# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Fixed

- Restore support for some old versions of Nix.
- A segfault with Nix < 2.34.1 when a primop uses its `EvalState`, for example to create its return value. Introduced in 0.3.0.
- The flake checks that `modules.flake.default` adds to a dependent no longer fail because of compiler warnings.
- The build scripts now accept unreleased Nix, such as version `2.37pre20261124_e7386085` of `nixVersions.git`.
- `modules.flake.default` no longer adds the checks of `nix-bindings-fetchers` and `nix-bindings-flake` when Nix is older than 2.29, which those crates require.

## [0.3.0] - 2026-12-01

### Added

- `EvalState::require_attrs_select` and `EvalState::require_attrs_select_opt` select an attribute by name without evaluating its value. These names forced the value before this release; see the rename under Changed. Requires Nix >= 2.32.
- `EvalState::require_attrs_has` returns whether an attribute set has an attribute, like `builtins.hasAttr`.
- `EvalStateUnsortedExt::require_attrs_select_idx_unsorted` selects an attribute name and value by index, in the evaluator's internal order, without evaluating the value. An out-of-bounds index is an error. Requires Nix >= 2.32.
- `EvalState::require_list_select_idx` selects a list element without evaluating it. Requires Nix >= 2.32.
- `EvalState::require_attrs` returns all attributes of a set as `(name, value)` pairs sorted by name, without evaluating the values, in any `FromIterator` container such as `Vec` or `BTreeMap`. Requires Nix >= 2.32.
- `EvalStateBuilder::set_setting` for configuring evaluator settings (e.g. `pure-eval`) without relying on global config state. Requires Nix >= 2.36. ([#69] by [@adisbladis])
- `PrimOp::to_value` — attach a primop to a fresh function `Value` in a given `EvalState`. Supersedes `EvalState::new_value_primop`, which remains as an alias and will be deprecated in a later release.
- `PrimOp::register` — register a primop as a global builtin via `nix_register_primop`, making it callable from every `EvalState` created afterwards. Statically-registered builtins were not previously expressible through the crate.
- `EvalState::new_value_bool`.
- `EvalState::new_value_null`.
- `EvalState::require_float` and `EvalState::new_value_float`. They exist only for completeness; avoid Nix floats if possible.
- `EvalState::require_system_path`, for path values relative to the file system root of the evaluating process, currently the only kind that Nix exposes.
- `EvalState::new_value_list`, to construct a list value from an `ExactSizeIterator` of values.
- `Store::get_version` returns the version of a store, or an empty string for a store without one, such as the dummy store. `nix_bindings_util::get_version` returns the version of the Nix library, and `nix_bindings_util::init` initializes libutil. ([#56] by [@RossComputerGuy])

### Changed

- **Breaking**: `EvalState::require_attrs_select` and `EvalState::require_attrs_select_opt` are renamed to `require_attrs_select_strict` and `require_attrs_select_opt_strict`. They force the selected attribute value, and in these bindings an accessor that forces its result has the `_strict` suffix.
  With Nix >= 2.32, the old names now select without forcing the attribute value, with the same signature, so existing calls still compile. A caller that relies on the forcing, for example to see an evaluation error at the selection, has to switch to the `_strict` name. With Nix < 2.32, the C API has no lazy selection, so only the `_strict` names exist and a call to an old name does not compile.
- **Breaking**: `EvalState::require_attrs_names_unsorted` is now a method of the extension trait `eval_state::unsorted::EvalStateUnsortedExt`. Attribute order is an evaluator internal that Nix expressions cannot see, and others should generally ignore, so it stays out of the main `EvalState` interface. Migration: add `use nix_bindings_expr::eval_state::unsorted::EvalStateUnsortedExt as _;`.
- **Breaking**: `PrimOp::new` no longer takes `&mut EvalState`. Primops are now constructed independent of any evaluation state — the `EvalState` a callback runs in is derived from the eval state Nix hands to the C callback, so the same constructor covers both ad-hoc (attached via `PrimOp::to_value`) and globally-registered (`PrimOp::register`) primops.
  Migration for nixops4-style call sites:
  ```rust
  // before
  let prim = PrimOp::new(&mut es, meta, Box::new(|es, args| ...))?;
  let f   = es.new_value_primop(prim)?;
  // after
  let prim = PrimOp::new(meta, Box::new(|es, args| ...))?;
  let f   = prim.to_value(&mut es)?;
  ```
- **Breaking**: `EvalState` no longer implements `Clone` and no longer exposes `weak_ref()` or an `EvalStateWeak` type — the previous primop dispatch relied on those; the new dispatch uses Nix's own `EvalState *` argument instead.
- **Breaking**: `EvalState::store()` and the internal `store` field are removed. The C API has no `nix_state_get_store`, so a primop-callback `EvalState` wrapper has no store to expose either way; callers who need the `Store` keep their own handle (as nixops4 already does).
- The flake no longer has a `nix` input, which was for development purposes. Dependents choose their Nix with the `perSystem.nix-bindings-rust.nixPackage` option, which defaults to `pkgs.nix` as before. This also removes an unused part of downstream lock files. ([#75] by [@roberth])

### Removed

- `EvalStateWeak` and `EvalState::weak_ref` — no longer needed now that the primop callback derives its `EvalState` from Nix's callback argument.
- `EvalState::store` accessor and `impl Clone for EvalState` — see above.

### Fixed

- The `EvalState::require_*` methods giving a type error in place of the evaluation error, with Nix >= 2.34, when called on a thunk whose evaluation had already failed. `EvalState::value_type_unforced` mapped the C API value type of a failed thunk, `NIX_TYPE_FAILED`, to `Some(ValueType::Unknown)`, so `EvalState::value_type` returned `Ok(ValueType::Unknown)`. `value_type_unforced` now returns `None` for it, as for any thunk, so `value_type` and the `require_*` methods force it again.
- Defend `EvalState::new_value_attrs`'s memory safety against buggy `ExactSizeIterator::len` implementations, which are possible without `unsafe`. ([#80] by [@roberth])

## [0.2.1] - 2026-05-16

### Added

- `StorePath` bindings: hash access and `Display` impl. ([#42] by [@Ericson2314])
- `Derivation::to_json_string`. ([#47] by [@Ericson2314])
- Experimental [harmonia](https://github.com/nix-community/harmonia) interop behind the `harmonia` feature flag: conversions for `StorePath` and `Derivation`. ([#43] by [@artemist]; see [issue #64])
- `primop::RecoverableError` for primop errors that should not be memoized in the thunk, allowing retry on next force. Required by Nix >= 2.34 ([release note](https://nix.dev/manual/nix/2.34/release-notes/rl-2.34.html#c-api-changes)) for recoverable errors to remain recoverable, as Nix 2.34 memoizes errors by default.

### Fixed

- aarch64 support for nix-bindings-util, nix-bindings-expr, and nix-bindings-store. ([#52] by [@RossComputerGuy], [#63] by [@dramforever] and [@roberth])
- Dev shell and build on Darwin. ([#52] by [@RossComputerGuy])
- `cargo doc` generation. ([#41])

### Changed

- Replace `lazy_static` with `std::sync::LazyLock`. ([#51] by [@RossComputerGuy])

## [0.2.0] - 2026-01-13

### Added

- Workaround for automatic C library input propagation in downstream Nix builds. ([#27] by [@roberth])
- `EvalStateBuilder::load_ambient_settings()` to control whether global Nix settings are loaded. ([#36] by [@roberth])

### Fixed

- Path coercion failing with "path does not exist" errors due to missing `eval_state_builder_load()` call. ([#36] by [@aanderse])

### Changed

- Split `nix-bindings-util-sys` (which contained all low-level FFI bindings) into separate per-library `*-sys` crates. ([#27] by [@Ericson2314])
  This allows downstream crates to depend on just the low-level bindings they need without pulling in higher-level crates.

## [0.1.0] - 2026-01-12

Initial release, extracted from the [nixops4 repository](https://github.com/nixops4/nixops4).

### Added

- `nix-bindings-store`: Rust bindings for Nix store operations
  - Store opening (auto, from URI, from environment)
  - Store path parsing and manipulation
  - `Store::get_fs_closure` ([#12] by [@RossComputerGuy], [@roberth])
  - `Clone` for `Derivation` ([#25] by [@Ericson2314])
  - Store deduplication workaround for [nix#11979]
  - aarch64 ABI support ([#26] by [@RossComputerGuy])
- `nix-bindings-expr`: Rust bindings for Nix expression evaluation
  - `EvalState` for evaluating Nix expressions
  - Value creation (int, string, attrs, thunks, primops, etc.)
  - Value inspection/extraction (`require_*` functions)
  - Attribute selection and manipulation
  - Thread registration for GC safety
- `nix-bindings-fetchers`: Rust bindings for Nix fetchers
- `nix-bindings-flake`: Rust bindings for Nix flake operations
  - Flake locking
  - Flake overriding
- `nix-bindings-util`: Shared utilities
  - Context management for Nix C API error handling
  - Settings access
- `nix-bindings-util-sys`: Low-level FFI bindings for all Nix C libraries

### Contributors

Thanks to everyone who contributed to the initial development, some of whom may not be listed with individual changes above:

- [@aanderse]
- [@Ericson2314]
- [@ErinvanderVeen]
- [@numinit]
- [@prednaz]
- [@Radvendii]
- [@roberth]
- [@RossComputerGuy]

<!-- end of 0.1.0 release section -->

[@aanderse]: https://github.com/aanderse
[@adisbladis]: https://github.com/adisbladis
[@artemist]: https://github.com/artemist
[@dramforever]: https://github.com/dramforever
[@Ericson2314]: https://github.com/Ericson2314
[@ErinvanderVeen]: https://github.com/ErinvanderVeen
[@numinit]: https://github.com/numinit
[@prednaz]: https://github.com/prednaz
[@Radvendii]: https://github.com/Radvendii
[@roberth]: https://github.com/roberth
[@RossComputerGuy]: https://github.com/RossComputerGuy

[#12]: https://github.com/nixops4/nix-bindings-rust/pull/12
[#25]: https://github.com/nixops4/nix-bindings-rust/pull/25
[#26]: https://github.com/nixops4/nix-bindings-rust/pull/26
[#27]: https://github.com/nixops4/nix-bindings-rust/pull/27
[#36]: https://github.com/nixops4/nix-bindings-rust/pull/36
[#41]: https://github.com/nixops4/nix-bindings-rust/pull/41
[#42]: https://github.com/nixops4/nix-bindings-rust/pull/42
[#43]: https://github.com/nixops4/nix-bindings-rust/pull/43
[#47]: https://github.com/nixops4/nix-bindings-rust/pull/47
[#51]: https://github.com/nixops4/nix-bindings-rust/pull/51
[#52]: https://github.com/nixops4/nix-bindings-rust/pull/52
[#56]: https://github.com/nixops4/nix-bindings-rust/pull/56
[#63]: https://github.com/nixops4/nix-bindings-rust/pull/63
[issue #64]: https://github.com/nixops4/nix-bindings-rust/issues/64
[#69]: https://github.com/nixops4/nix-bindings-rust/pull/69
[#75]: https://github.com/nixops4/nix-bindings-rust/pull/75
[#80]: https://github.com/nixops4/nix-bindings-rust/pull/80
[Unreleased]: https://github.com/nixops4/nix-bindings-rust/compare/0.3.0...HEAD
[0.3.0]: https://github.com/nixops4/nix-bindings-rust/compare/0.2.1...0.3.0
[0.2.1]: https://github.com/nixops4/nix-bindings-rust/compare/0.2.0...0.2.1
[0.2.0]: https://github.com/nixops4/nix-bindings-rust/compare/0.1.0...0.2.0
[0.1.0]: https://github.com/nixops4/nix-bindings-rust/releases/tag/0.1.0
[nix#11979]: https://github.com/NixOS/nix/issues/11979
