{ pkgs }:

pkgs.buildEnv {
  name = "fabro-thalassa-services";
  paths = with pkgs; [
    certbot
    curl
    dbus
    docker
    nginx
    shadow
  ];
  pathsToLink = [ "/bin" "/sbin" "/share/dbus-1" ];
}
