{ pkgs, listen }:

let
  inherit (pkgs) lib;
  tools = import ./fabro-tools.nix { inherit pkgs; };
  host = "fabro.brainhive.nl";
  knownHosts = pkgs.writeText "factory-next-fabro-known-hosts" ''
    ${host} ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAINdsYPAkxIA1RM7QwyH+sVV2Y07Y34xXyCDqsNERqd1Y
  '';
  remote = pkgs.writeShellScript "factory-next-remote" ''
    case "$1" in
      artifact)
        [[ $# == 3 && $2 =~ ^(plans|revisions)$ && $3 =~ ^[[:alnum:]]{32}$ ]] || exit 2
        ;;
      submit)
        [[ $# == 2 && $2 =~ ^(plan|plan-preview|codex)$ ]] || exit 2
        ;;
      *) exit 2 ;;
    esac
    exec ${pkgs.openssh}/bin/ssh -o BatchMode=yes -o ConnectTimeout=5 \
      -o ServerAliveInterval=5 -o ServerAliveCountMax=2 \
      -o StrictHostKeyChecking=yes -o UserKnownHostsFile=${knownHosts} \
      fabro-admin@${host} sudo -n /usr/local/libexec/factory-next-remote "$@"
  '';
  submit = kind: ''
    set -eu
    if [ "$#" -ne 1 ]; then
      echo 'Usage: fabro-${kind} ${if kind == "codex" then "\"Describe the change\"" else "/path/to/ticket.md"}' >&2
      exit 2
    fi
    ${listen.selectHost}
    exec ${pkgs.python3}/bin/python3 ${./fabro/submit.py} ${kind} "$1" "http://$review_host:8411" ${remote}
  '';
in
{
  packages = lib.optional tools.supported tools.fabro;
  env = {
    FABRO_SERVER = "https://${host}";
    FABRO_NO_UPGRADE_CHECK = "1";
  };
  artifactReader = pkgs.writeShellScript "factory-next-remote-artifact" ''
    exec ${pkgs.coreutils}/bin/timeout 15s ${remote} artifact "$@"
  '';
  fabroPlanReader = tokenFile: pkgs.writeShellScript "factory-next-fabro-plan" ''
    exec ${pkgs.coreutils}/bin/timeout 12s ${pkgs.python3}/bin/python3 \
      ${./fabro/read-plan.py} https://${host} ${lib.escapeShellArg tokenFile} "$@"
  '';
  scripts = {
    fabro-plan.exec = submit "plan";
    fabro-plan-preview.exec = submit "plan-preview";
    fabro-codex.exec = submit "codex";
  };
}
