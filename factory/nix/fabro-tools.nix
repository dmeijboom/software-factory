{ pkgs }:

let
  inherit (pkgs) lib stdenv;
  platform = stdenv.hostPlatform.system;
  releases = {
    x86_64-linux = {
      target = "x86_64-unknown-linux-musl";
      hash = "11b48d2b81eeb22e72e12687766e079edf930bc5670460cf40901a39e0c6b64a";
    };
    aarch64-linux = {
      target = "aarch64-unknown-linux-musl";
      hash = "161ccb154ae5852c1f540358888aaf5f7b8d51a3785abbd498164c9cdb6f2050";
    };
    aarch64-darwin = {
      target = "aarch64-apple-darwin";
      hash = "1ce78c4465adc39bd2ba78cc493f2e10c4fc3ece1c5767b524968ed5024d0123";
    };
  };
  supported = builtins.hasAttr platform releases;
  release = releases.${platform};
  fabro = stdenv.mkDerivation rec {
    pname = "fabro";
    version = "0.457.0-nightly.0";
    src = pkgs.fetchurl {
      url = "https://github.com/fabro-sh/fabro/releases/download/v${version}/fabro-${release.target}.tar.gz";
      sha256 = release.hash;
    };
    dontStrip = true;
    installPhase = ''
      install -Dm755 fabro "$out/bin/fabro"
    '';
  };
  codexAcp = pkgs.buildNpmPackage {
    pname = "codex-acp";
    version = "2.17.0";
    src = ./codex-acp;
    npmDepsHash = "sha256-zO9FNmnQc3gQsQpR01R6LWCNmvAPjdFOqJZ6QDVm0lE=";
    npmFlags = [ "--ignore-scripts" ];
    dontNpmBuild = true;
    nativeBuildInputs = [ pkgs.makeWrapper ] ++ lib.optionals stdenv.hostPlatform.isLinux [ pkgs.autoPatchelfHook ];
    buildInputs = lib.optionals stdenv.hostPlatform.isLinux [ stdenv.cc.cc.lib ];
    installPhase = ''
      runHook preInstall
      mkdir -p "$out/lib/codex-acp"
      cp -r node_modules "$out/lib/codex-acp/"
      makeWrapper ${pkgs.nodejs}/bin/node "$out/bin/codex-acp" \
        --add-flags "$out/lib/codex-acp/node_modules/@agentclientprotocol/codex-acp/dist/index.js"
      makeWrapper ${pkgs.nodejs}/bin/node "$out/bin/codex" \
        --add-flags "$out/lib/codex-acp/node_modules/@openai/codex/bin/codex.js"
      runHook postInstall
    '';
  };
in
{
  inherit supported fabro codexAcp;
  legacyAgentPackages = lib.optionals supported [ codexAcp ]
    ++ lib.optionals stdenv.hostPlatform.isLinux [ pkgs.bubblewrap ];
}
