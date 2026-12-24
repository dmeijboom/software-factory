{
  pkgs,
  name ? "fabro-checkout",
  extraPackages ? [ ],
}:

pkgs.dockerTools.buildLayeredImage {
  inherit name;
  tag = "nix";
  contents = (with pkgs; [
    bash
    coreutils
    dockerTools.binSh
    dockerTools.caCertificates
    dockerTools.fakeNss
    dockerTools.usrBinEnv
    findutils
    gitMinimal
    gnugrep
    gnutar
    gzip
    util-linuxMinimal
  ]) ++ extraPackages;
  extraCommands = ''
    mkdir -p tmp root
    chmod 1777 tmp
  '';
  config.Env = [ "HOME=/root" "PATH=/bin:/usr/bin" "SSL_CERT_FILE=/etc/ssl/certs/ca-bundle.crt" ];
}
