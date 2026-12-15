{ pkgs ? import <nixpkgs> {} }:
let runtime = import ./runtime-libs.nix { inherit pkgs; };
in pkgs.mkShell {
  packages = with pkgs; [ cargo rustc rustfmt clippy pkg-config clang jq ripgrep ];
  buildInputs = (with pkgs; [ dbus pipewire ffmpeg ]) ++ runtime;
  LIBCLANG_PATH = "${pkgs.libclang.lib}/lib";
  LD_LIBRARY_PATH = pkgs.lib.makeLibraryPath ([ pkgs.pipewire ] ++ runtime);
}
