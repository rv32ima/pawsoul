self:
{
  config,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.services.pawsoul;
  tomlFormat = pkgs.formats.toml { };
  configFile = tomlFormat.generate "pawsoul.toml" cfg.settings;
in
{
  options.services.pawsoul = {
    enable = lib.mkEnableOption "pawsoul headless Soulseek daemon";

    package = lib.mkOption {
      type = lib.types.package;
      default = self.packages.${pkgs.stdenv.hostPlatform.system}.pawsoul;
      description = "The pawsoul package to run.";
    };

    user = lib.mkOption {
      type = lib.types.str;
      default = "pawsoul";
      description = "User account under which pawsoul runs.";
    };

    group = lib.mkOption {
      type = lib.types.str;
      default = "pawsoul";
      description = "Group under which pawsoul runs.";
    };

    dataDir = lib.mkOption {
      type = lib.types.str;
      default = "/var/lib/pawsoul";
      description = "Persistent state directory for pawsoul SQLite database.";
    };

    openFirewall = lib.mkOption {
      type = lib.types.bool;
      default = false;
      description = "Whether to open the Soulseek peer listen port in the firewall.";
    };

    environmentFile = lib.mkOption {
      type = lib.types.nullOr lib.types.path;
      default = null;
      description = "Optional EnvironmentFile containing PAWSOUL_USERNAME, PAWSOUL_PASSWORD, PAWSOUL_API_KEY, etc.";
    };

    settings = lib.mkOption {
      type = tomlFormat.type;
      default = { };
      description = "TOML configuration for pawsoul.";
    };
  };

  config = lib.mkIf cfg.enable {
    users.users = lib.mkIf (cfg.user == "pawsoul") {
      pawsoul = {
        isSystemUser = true;
        group = cfg.group;
        home = cfg.dataDir;
        createHome = true;
      };
    };

    users.groups = lib.mkIf (cfg.group == "pawsoul") {
      pawsoul = { };
    };

    networking.firewall.allowedTCPPorts = lib.mkIf cfg.openFirewall [
      (cfg.settings.soulseek.listen_port or 50300)
    ];

    systemd.services.pawsoul = {
      description = "pawsoul headless Soulseek daemon";
      after = [ "network-online.target" ];
      wants = [ "network-online.target" ];
      wantedBy = [ "multi-user.target" ];

      serviceConfig = {
        Type = "simple";
        User = cfg.user;
        Group = cfg.group;
        UMask = "0007";
        LimitNOFILE = 65536;
        ExecStart = "${lib.getExe cfg.package} --config ${configFile}";
        Restart = "on-failure";
        RestartSec = 5;
        StateDirectory = lib.mkIf (cfg.dataDir == "/var/lib/pawsoul") "pawsoul";
        EnvironmentFile = lib.mkIf (cfg.environmentFile != null) cfg.environmentFile;

        # Sandboxing for an internet-facing P2P daemon
        ProtectSystem = "strict";
        ProtectHome = true;
        PrivateTmp = true;
        PrivateDevices = true;
        NoNewPrivileges = true;
        CapabilityBoundingSet = "";
        AmbientCapabilities = "";
        ProtectKernelTunables = true;
        ProtectKernelModules = true;
        ProtectKernelLogs = true;
        ProtectControlGroups = true;
        ProtectClock = true;
        ProtectHostname = true;
        LockPersonality = true;
        MemoryDenyWriteExecute = true;
        RestrictNamespaces = true;
        RestrictRealtime = true;
        RestrictSUIDSGID = true;
        RestrictAddressFamilies = [
          "AF_INET"
          "AF_INET6"
          "AF_UNIX"
        ];
        SystemCallArchitectures = "native";
        SystemCallFilter = [
          "@system-service"
          "~@privileged"
          "~@resources"
        ];
        ReadWritePaths = [
          cfg.dataDir
          (cfg.settings.directories.downloads or "/media/downloads/slskd/complete")
          (cfg.settings.directories.incomplete or "/media/downloads/slskd/incomplete")
        ];
        ReadOnlyPaths = cfg.settings.shares.directories or [ ];
      };
    };
  };
}
