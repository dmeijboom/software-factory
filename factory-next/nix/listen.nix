{ lib, netbird }:

{
  selectHost = ''
    review_host=127.0.0.1
    review_interface=
    ${lib.optionalString (netbird != null) ''
      if [ "$(hostname -s)" = ${lib.escapeShellArg netbird.machine} ]; then
        review_host=${lib.escapeShellArg netbird.host}
        review_interface=${lib.escapeShellArg netbird.interface}
      fi
    ''}
  '';
  resolveBind = ''
    review_addr=$review_host
    if [ -n "$review_interface" ]; then
      review_addr=$(getent ahostsv4 "$review_host" | awk 'NR == 1 { print $1 }')
      if [ -z "$review_addr" ] || ! ip -o -4 addr show dev "$review_interface" | awk -v addr="$review_addr" 'split($4, ip, "/") && ip[1] == addr { found=1 } END { exit !found }'; then
        echo "Could not resolve $review_host to this host's NetBird interface." >&2
        exit 1
      fi
    fi
  '';
}
