{ pkgs ? import <nixpkgs> {}, withGui ? true }:
let runtime = import ./runtime-libs.nix { inherit pkgs; };
in pkgs.rustPlatform.buildRustPackage {
  pname = "librepods-native";
  version = "0.1.0";
  src = pkgs.lib.cleanSourceWith {
    src = ./.;
    filter = path: type: builtins.baseNameOf path != "target" && pkgs.lib.cleanSourceFilter path type;
  };
  cargoLock.lockFile = ./Cargo.lock;
  buildFeatures = pkgs.lib.optional withGui "iced";
  nativeBuildInputs = with pkgs; [ pkg-config rustPlatform.bindgenHook makeWrapper ];
  buildInputs = (with pkgs; [ dbus pipewire ffmpeg ]) ++ pkgs.lib.optionals withGui runtime;
  postInstall = ''
    mkdir -p $out/lib/systemd/user
    substitute deploy/librepodsd@.service $out/lib/systemd/user/librepodsd@.service --subst-var out
    substitute deploy/librepodsd.service $out/lib/systemd/user/librepodsd.service --subst-var out
    mkdir -p $out/share/doc/librepods-native
    cp README.md ARCHITECTURE.md SOURCES.md deploy/config.example.json $out/share/doc/librepods-native/
  '' + pkgs.lib.optionalString withGui ''
    install -Dm644 deploy/org.librepods.Client.desktop $out/share/applications/org.librepods.Client.desktop
    wrapProgram $out/bin/librepods-ui --prefix LD_LIBRARY_PATH : ${pkgs.lib.makeLibraryPath runtime}
  '';
  meta = {
    description = "Native PipeWire AirPods microphone service and independent client";
    license = pkgs.lib.licenses.gpl3Plus;
    platforms = pkgs.lib.platforms.linux;
  };
}
