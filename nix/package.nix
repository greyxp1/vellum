{
  fontconfig,
  installShellFiles,
  lib,
  libgbm,
  libxkbcommon,
  pkg-config,
  rustPlatform,
  versionCheckHook,
  vulkan-loader,
  wayland,
}:

let
  cargoToml = fromTOML (builtins.readFile ../Cargo.toml);
in
rustPlatform.buildRustPackage {
  pname = cargoToml.package.name;
  inherit (cargoToml.package) version;

  src = lib.fileset.toSource {
    root = ../.;
    fileset = lib.fileset.unions [
      ../Cargo.toml
      ../Cargo.lock
      ../build.rs
      (lib.fileset.fileFilter (file: file.hasExt "md") ../docs)
      ../src
      ../xtask/Cargo.toml
      ../xtask/src
    ];
  };

  cargoLock.lockFile = ../Cargo.lock;

  __structuredAttrs = true;

  env.VELLUM_GEN_DIR = "generated";

  nativeBuildInputs = [
    installShellFiles
    pkg-config
  ];

  buildInputs = [
    fontconfig
    libgbm
    libxkbcommon
    wayland
  ];

  postInstall = ''
    installManPage "$VELLUM_GEN_DIR"/man/*.1 "$VELLUM_GEN_DIR"/man/vellum.5
    installShellCompletion "$VELLUM_GEN_DIR"/completions/vellum.{bash,fish,nu} \
      --zsh "$VELLUM_GEN_DIR"/completions/_vellum
    install -Dm644 "$VELLUM_GEN_DIR"/completions/vellum.elv \
      $out/share/elvish/lib/vellum.elv
    install -Dm644 "$VELLUM_GEN_DIR"/completions/_vellum.ps1 \
      $out/share/powershell/vellum.Completion.ps1
  '';

  postFixup = ''
    # wgpu loads Vulkan dynamically, so its path must be added after RPATH shrinking.
    patchelf --add-rpath "${lib.makeLibraryPath [vulkan-loader]}" "$out/bin/vellum"
  '';

  doInstallCheck = true;
  nativeInstallCheckInputs = [versionCheckHook];

  meta = {
    inherit (cargoToml.package) description;
    homepage = cargoToml.package.repository;
    downloadPage = "${cargoToml.package.repository}/releases";
    license =
      with lib.licenses;
      AND [
        isc
        mit
      ];
    mainProgram = "vellum";
    platforms = lib.platforms.linux;
  };
}
