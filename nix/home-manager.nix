self:
{ config, lib, pkgs, ... }:
let
  cfg = config.services.hotrod;
  shared = import ./settings.nix { inherit lib pkgs self; };
  service = shared.service cfg.package;
in
{
  options.services.hotrod = shared.options;

  config = lib.mkIf cfg.enable {
    home.packages = [ cfg.package ];
    xdg.configFile."hotrod/config.toml" = lib.mkIf (cfg.settings != { }) { source = shared.file cfg.settings; };
    systemd.user.services.hotrod = {
      Unit = {
        Description = service.description;
        X-Restart-Triggers = lib.optional (cfg.settings != { }) "${shared.file cfg.settings}";
      };
      Service = service.settings // { ExecStart = service.exec; };
      Install.WantedBy = [ "default.target" ];
    };
  };
}
