# SPDX-FileCopyrightText: 2026 Mohamed Hammad & Spacecraft Software
# SPDX-License-Identifier: GPL-3.0-or-later
#
# Nix derivation for Engram (Standard section 5.5).
#
# Two ways in:
#
#   nix build                          # via flake.nix, builds this checkout
#   nix-build packaging/default.nix    # release build from the tagged tarball
#
# The flake passes `srcOverride = self`, skipping the fetchFromGitHub path.
# That is what makes a from-checkout build work between releases; without
# it, the tagged v${version} tarball is fetched and checked against `hash`.
#
# Dependencies: a checkout build vendors from the committed Cargo.lock, so
# there is no hash to regenerate on every dependency bump. A release build
# vendors from the *tarball's* lockfile through `cargoHash` instead -- the
# working tree's Cargo.lock names a different engram version once main has
# moved on, and buildRustPackage refuses a lockfile that differs from src's.

{ lib
, rustPlatform
, fetchFromGitHub
, texinfo
, sqlite
  # Override to build a working tree (the flake does). When null, the tagged
  # release tarball is fetched instead.
  #
  # Deliberately not named `src`. callPackage fills any unbound argument from
  # nixpkgs, and nixpkgs *has* a `src` attribute, so a `src ? null` default is
  # silently overridden and `callPackage ./packaging/default.nix { }` fails
  # with a baffling error about that unrelated package. `version` has no such
  # clash.
, srcOverride ? null
, version ? "0.8.0"
}:

rustPlatform.buildRustPackage ({
  pname = "engram";
  inherit version;

  # Under `srcOverride = self` this is the git tree, so .gitignore does the
  # source filtering for free: *.db (the local store and its -wal/-shm
  # siblings), /target, chat/ and research/ never reach the store. That is why
  # there is no hand-rolled `builtins.path` filter here any more -- the old one
  # excluded .git/target/engram.db but silently missed chat/ and research/.
  src =
    if srcOverride != null then
      srcOverride
    else
      fetchFromGitHub {
        owner = "Spacecraft-Software";
        repo = "Engram";
        rev = "v${version}";
        # NAR hash of the unpacked v0.8.0 tag. Bump it together with the
        # `version` default above; the flake never takes this branch.
        hash = "sha256-0W28yflPbvr8/aofd2SzPTP9O98Y7P360/d9+nB1Mhg=";
      };

  # rusqlite asks for its `bundled` feature (vendored SQLite compiled from C),
  # but nixpkgs' cargo-setup-hook exports LIBSQLITE3_SYS_USE_PKG_CONFIG=1,
  # which overrides `bundled` and links the system library instead. Without
  # SQLite here the link fails with `cannot find -lsqlite3` (seen 2026-12-12
  # with nixos-unstable). Under an older nixpkgs that does not export the
  # variable, `bundled` wins and this input is simply unused, so it is safe
  # either way. Do not remove it to "clean up".
  buildInputs = [ sqlite ];

  nativeBuildInputs = [ texinfo ];

  # Standard section 8: the Texinfo manual ships with the package. It is
  # generated, not committed, so it is built here. Engram's manual Makefile
  # lives in doc/, not at the repository root.
  postBuild = ''
    make -C doc info
  '';

  postInstall = ''
    install -Dm644 doc/engram.info "$out/share/info/engram.info"
    install -Dm644 README.md   "$out/share/doc/engram/README.md"
    install -Dm644 NOTICE.md   "$out/share/doc/engram/NOTICE.md"
  '';

  meta = {
    description = "Shared verbatim chat memory for multi-model LLM pipelines";
    homepage = "https://Engram.SpacecraftSoftware.org/";
    license = lib.licenses.gpl3Plus;
    mainProgram = "engram";
    platforms = lib.platforms.unix;
  };
} // (
  if srcOverride != null then {
    # The lockfile is committed, so Nix can vendor from it directly.
    # `outputHashes` stays empty: every dependency comes from crates.io.
    cargoLock.lockFile = ../Cargo.lock;
  } else {
    # Vendor hash of the v0.8.0 tarball's Cargo.lock. Bump with `hash`.
    cargoHash = "sha256-VZZf7I9jkh5xw8WUxExSr0q/hmL06JHifgFtOwSqIhI=";
  }
))
