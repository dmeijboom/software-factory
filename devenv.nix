{ pkgs, ... }:

{
  packages = with pkgs; [
    python314
    uv
  ];

  languages.rust = {
    enable = true;
    toolchainFile = ./rust-toolchain.toml;
  };

  env.UV_PYTHON_DOWNLOADS = "never";
}
