{ pkgs }:

pkgs.dockerTools.buildLayeredImage {
  name = "fabro-checkout";
  tag = "nix";
  contents = with pkgs; [
    bash
    coreutils
    dockerTools.binSh
    dockerTools.caCertificates
    dockerTools.fakeNss
    dockerTools.usrBinEnv
    findutils
    gitMinimal
    gnutar
    gzip
    util-linuxMinimal
  ];
  extraCommands = ''
    mkdir -p tmp root
    chmod 1777 tmp
  '';
  config.Env = [ "PATH=/bin:/usr/bin" "SSL_CERT_FILE=/etc/ssl/certs/ca-bundle.crt" ];
}
