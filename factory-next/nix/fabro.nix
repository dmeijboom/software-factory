{ pkgs }:

let
  inherit (pkgs) lib;
  host = "fabro.brainhive.nl";
in
{
  fabroReviewReader = tokenFile: pkgs.writeShellScript "factory-next-fabro-review" ''
    exec ${pkgs.coreutils}/bin/timeout 18s ${pkgs.python3}/bin/python3 \
      ${./fabro/read-review.py} https://${host} ${lib.escapeShellArg tokenFile} "$@"
  '';
}
