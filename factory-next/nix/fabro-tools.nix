{ pkgs }:

let
  inherit (pkgs) lib stdenv;
  platform = stdenv.hostPlatform.system;
  releases = {
    x86_64-linux = {
      target = "x86_64-unknown-linux-musl";
      hash = "27ff7a930950a322fcd5debdba7e35f63e999179169ccbaadbe502090094d7b0";
    };
    aarch64-linux = {
      target = "aarch64-unknown-linux-musl";
      hash = "1c3e7f25410f14d2407782b1effebc450138a65e3b5e844937c5edb6474c8731";
    };
    aarch64-darwin = {
      target = "aarch64-apple-darwin";
      hash = "cc77fad7a34ceefb4d2ee1e7f56a4f3fb1aeaf993069437e6a309ddcf9f53f10";
    };
  };
  supported = builtins.hasAttr platform releases;
  release = releases.${platform};
  fabro = stdenv.mkDerivation rec {
    pname = "fabro";
    version = "0.254.0";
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
  packages = lib.optionals supported [ fabro codexAcp pkgs.jujutsu ]
    ++ lib.optionals stdenv.hostPlatform.isLinux [ pkgs.bubblewrap ];
}
