{ ... }:

{
  imports = [ ./factory-next/devenv.nix ];

  factoryNext.netbird = {
    machine = "dev-01";
    host = "dev-01.brain.hive";
    interface = "wt0";
  };
}
