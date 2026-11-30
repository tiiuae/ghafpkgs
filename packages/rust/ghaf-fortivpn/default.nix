# SPDX-FileCopyrightText: 2026 TII (SSRC) and the Ghaf contributors
# SPDX-License-Identifier: Apache-2.0
{
  component,
  crane,
  ghafFortivpnSrc,
  lib,
  pkgs,
}:
let
  craneLib = (crane.mkLib pkgs).overrideScope (
    _final: prev: {
      downloadCargoPackageFromGit =
        args:
        assert lib.assertMsg (builtins.isString (args.hash or null) && args.hash != "") ''
          Missing or invalid ${packageName} Git hash for ${args.git}#${args.rev}.
          Run `nix run .#update-deps -- --refresh-fortivpn-hashes` in ghafpkgs.
        '';
        prev.downloadCargoPackageFromGit args;
    }
  );
  isGui = component == "gui";
  packageName = if isGui then "ghaf-fortivpn" else "ghaf-fortivpn-service";
  dlopenLibraries = with pkgs; [
    libxkbcommon
    vulkan-loader
    wayland
  ];
  commonArgs = {
    outputHashes = {
      "git+https://github.com/iced-rs/cryoglyph.git?rev=e429a025df36ab8145708acb309080ae3deec17a#e429a025df36ab8145708acb309080ae3deec17a" =
        "sha256-10JUHl1ktbqLaReuiU3HPa4r2KvsoryyJoF3BFoge3U=";
      "git+https://github.com/jackpot51/rust-atomicwrites#043ab4859d53ffd3d55334685303d8df39c9f768" =
        "sha256-QZSuGPrJXh+svMeFWqAXoqZQxLq/WfIiamqvjJNVhxA=";
      "git+https://github.com/pop-os/cosmic-protocols#815b2c5df84a4a82eb8fb505343f8ebde6aefc38" =
        "sha256-5BEUK/+RwSk6X3/4NRY91Ef1b/vZ0nk0oObN0Y1ylz0=";
      "git+https://github.com/pop-os/cosmic-settings-daemon#a8d9d84cd1c13af510a20dc0f4ab1156c5726515" =
        "sha256-6Q6oFWFEpTkhRDKrXZ8d/LU+2w4xLEPn7Lfkgw2J8FQ=";
      "git+https://github.com/pop-os/dbus-settings-bindings#6ccc9fbf034220f0142bc907a7d7513b49aba0e1" =
        "sha256-suu8Wmzqe9EGo+LrOQ7N0iVydT/X8qPsU4grqTWD+Tw=";
      "git+https://github.com/pop-os/freedesktop-icons#ab4c57b8e416c6af9297cb04d101889896fd9a92" =
        "sha256-tPriTi5L0mFMHjo5xpF5cmKGHqlX3WUO7EZAgVdBpS4=";
      "git+https://github.com/pop-os/libcosmic#12ae9ef3a8b9e36e6fb8459444341b680c2ccc7a" =
        "sha256-eN10Yge7SW+EIVP/vIM+2JyK9a4flU4gwl+pIAa8FMU=";
      "git+https://github.com/pop-os/smithay-clipboard?tag=sctk-0.20#859b02c88f45c554049a67c6ddeec1692ce0e20b" =
        "sha256-GojAFRbhJcP0Rpr+v9WOivgW9x38PZdeBWTbMhkDB3A=";
      "git+https://github.com/pop-os/softbuffer?tag=cosmic-4.0#c2b2c19ddb38ff17495643699f97cb1f2064a1be" =
        "sha256-9Ret/nfieBFl4yJ9TddyWsSuS7sI4QAza/TZrxYMb+I=";
      "git+https://github.com/pop-os/window_clipboard.git?tag=sctk-0.20#f68595ee0e62fbd6589f4709b5aaa5c3c7ea5f6c" =
        "sha256-WO3JFbE+6ESRAfkxrnEFeZyGuhUHLOKOVHcGQyHwoK0=";
      "git+https://github.com/pop-os/winit.git?rev=9567503#9567503d34130113e36b0167a2b8829c3756e429" =
        "sha256-/H+D2Szeaufte6gbGQelOcvU4JhncJ9k9XTFr0q7PTw=";
      "git+https://github.com/wash2/accesskit?rev=6c20249#6c20249d3b9fd45e7002efad9f6b6171a9257912" =
        "sha256-6TWK4HXc2a4XSf13/nksZoihMqZurQ7tBGY8+2DaPuY=";
    };
    src = ghafFortivpnSrc + "/${component}";
    strictDeps = true;
    pname = packageName;
    version = "0.1.0";
    cargoExtraArgs = "-p ${packageName}";
    CARGO_BUILD_INCREMENTAL = "false";
    RUST_BACKTRACE = "1";
    nativeBuildInputs = [ pkgs.pkg-config ] ++ lib.optional isGui pkgs.makeWrapper;
    buildInputs =
      lib.optionals isGui dlopenLibraries
      ++ lib.optionals (!isGui) [
        pkgs.openssl
        pkgs.openconnect
      ];
  };
  cargoArtifacts = craneLib.buildDepsOnly commonArgs;
  cargoTest = craneLib.cargoTest (commonArgs // { inherit cargoArtifacts; });
  cargoClippy = craneLib.cargoClippy (
    commonArgs
    // {
      inherit cargoArtifacts;
      cargoClippyExtraArgs = "--all-targets -- --deny warnings";
    }
  );
in
craneLib.buildPackage (
  commonArgs
  // {
    inherit cargoArtifacts;

    passthru.tests = {
      inherit cargoClippy cargoTest;
    };

    postInstall = lib.optionalString isGui ''
      wrapProgram "$out/bin/ghaf-fortivpn" \
        --prefix LD_LIBRARY_PATH : ${lib.makeLibraryPath dlopenLibraries}

      install -Dm644 org.ghaf.FortiVpn.desktop \
        "$out/share/applications/org.ghaf.FortiVpn.desktop"
    '';

    meta = {
      description =
        if isGui then
          "Secure Fortinet VPN profile creator for Ghaf"
        else
          "Backend for secure Fortinet VPN profile creation in Ghaf";
      homepage = "https://github.com/tiiuae/ghaf-fortivpn";
      license = lib.licenses.asl20;
      mainProgram = packageName;
      platforms = lib.platforms.linux;
    };
  }
)
