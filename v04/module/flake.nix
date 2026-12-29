{
  description = "The auction_engine core module on LEZ 0.4, and the auction_ffi library behind it";

  inputs = {
    # Version 0.8.1 on LEZ v0.4.1, the release the engine runs on, at the commit from which a send signs for its
    # accounts (earlier commits of 0.8.1 send without a signature). 0.8.2 moves on to a later LEZ. It carries the
    # module builder and the LEZ sources it was made with, so everything below comes from the same two pins.
    lez_core.url = "github:logos-blockchain/logos-execution-zone-module?rev=5abb440364b73549b4c1787f6a3affd9f654f629";
    # This repository: the library is a crate of `v04`, which also uses `crates`.
    repository = {
      url = "path:../..";
      flake = false;
    };
  };

  outputs = inputs@{ lez_core, repository, ... }:
    let
      builder = lez_core.inputs.logos-module-builder;
      lez = lez_core.inputs.logos-execution-zone;
      inherit (lez.inputs.nixpkgs) lib;

      # Nix hands the repository over as `…/v04/module/../..`. As a path it has one spelling, which the filters
      # here and in crane depend on.
      root = /. + builtins.unsafeDiscardStringContext "${repository}";
      argumentTypes = "programs/auction_engine/core/src";
      # What the library compiles from, so that an edit elsewhere in the repository does not rebuild it.
      sources = lib.cleanSourceWith {
        name = "source";
        src = root;
        filter = path: _type:
          let relative = lib.removePrefix "${toString root}/" path; in
          relative == "v04"
          || lib.hasPrefix "v04/" relative
            && !lib.any (d: lib.hasPrefix "v04/${d}" relative) [ "module" "scripts" "README.md" ]
          || relative == "crates" || lib.hasPrefix "crates/" relative
          # `auction_engine_params` compiles the v0.2.4 program's argument types from their own files.
          || lib.hasPrefix relative argumentTypes || lib.hasPrefix argumentTypes relative
          # The shared crates take their edition and lints from the root manifest.
          || relative == "Cargo.toml";
      };

      auctionFfi = system:
        let
          pkgs = import lez.inputs.nixpkgs {
            inherit system;
            overlays = lez.inputs.logos-nix.lib.nativeOverlays ++ [ lez.inputs.rust-overlay.overlays.default ];
          };
          craneLib = (lez.inputs.crane.mkLib pkgs).overrideToolchain
            (pkgs.rust-bin.fromRustupToolchainFile (root + "/v04/rust-toolchain.toml"));
          # On its own, so that only a change of the lock file builds the dependencies again.
          cargoLock = builtins.path { path = root + "/v04/Cargo.lock"; name = "Cargo.lock"; };
          args = {
            pname = "auction_ffi";
            version = "0.2.0";
            src = sources;
            inherit cargoLock;
            # `lee`'s build script looks for LEZ's `artifacts` in its own directory and above. Vendoring gives
            # every crate a directory of its own, so each one gets a link to them.
            cargoVendorDir = craneLib.vendorCargoDeps {
              inherit cargoLock;
              overrideVendorGitCheckout = packages: checkout:
                if lib.any (p: lib.hasInfix "logos-execution-zone.git" (p.source or "")) packages then
                  checkout.overrideAttrs (_: {
                    postInstall = ''
                      for crate in $out/*/; do ln -s $out/.artifacts "$crate"artifacts; done
                      cp -r artifacts $out/.artifacts
                    '';
                  })
                else
                  checkout;
            };
            postUnpack = ''
              cd $sourceRoot/v04
              sourceRoot="."
            '';
            strictDeps = true;
            cargoExtraArgs = "--locked -p auction_ffi";
            doCheck = false;
            buildInputs = [ pkgs.openssl pkgs.pcsclite ];
            nativeBuildInputs = [ pkgs.pkg-config pkgs.clang pkgs.python3 ];
            LIBCLANG_PATH = "${pkgs.llvmPackages.libclang.lib}/lib";
            # The prebuilt proof circuits and prover library the build scripts would otherwise download.
            LBC_ROOT_DIR = lez.inputs.logos-blockchain-circuits.packages.${system}.default;
            RAPIDSNARK_LIB_DIR = lez.inputs.rust-rapidsnark.packages.${system}.rapidsnark;
            # The library runs no guest program, so none is compiled.
            RISC0_SKIP_BUILD = "1";
            preBuild = "export HOME=$(mktemp -d)";
          };
        in
        craneLib.buildPackage (args // {
          # A `cargo check` first, crane's default, would compile the dependencies' build scripts twice.
          cargoArtifacts = craneLib.buildDepsOnly (args // { cargoCheckCommand = "true"; });
          postInstall = ''
            mkdir -p $out/include
            cp auction_ffi/include/auction_ffi.h $out/include/
          '' + lib.optionalString pkgs.stdenv.isDarwin ''
            # The module builder does not put external libraries beside the plugin: use an absolute name.
            install_name_tool -id "$out/lib/libauction_ffi.dylib" $out/lib/libauction_ffi.dylib
          '';
        });

      library.packages = lib.genAttrs [ "x86_64-linux" "aarch64-linux" "aarch64-darwin" ] (system: {
        auction_ffi = auctionFfi system;
      });
    in
    lib.recursiveUpdate
      (builder.lib.mkLogosModule {
        src = ./.;
        configFile = ./metadata.json;
        flakeInputs = inputs // { logos-module-builder = builder; };
        externalLibInputs.auction_ffi = {
          input = library;
          packages.default = "auction_ffi";
        };
        tests = {
          dir = ./tests;
          mockCLibs = [ "auction_ffi" ];
          # The mocked library is not built, so its header comes from the repository source.
          preConfigure = ''
            cp ${repository}/v04/auction_ffi/include/auction_ffi.h ./generated_code/
          '';
        };
      })
      library;
}
