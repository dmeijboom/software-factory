{ pkgs }:

let
  inherit (pkgs) lib;
  host = "fabro.brainhive.nl";
in
{
  fabroPlanReader = tokenFile: pkgs.writeShellScript "factory-next-fabro-plan" ''
    exec ${pkgs.coreutils}/bin/timeout 12s ${pkgs.python3}/bin/python3 \
      ${./fabro/read-plan.py} https://${host} ${lib.escapeShellArg tokenFile} "$@"
  '';
}
